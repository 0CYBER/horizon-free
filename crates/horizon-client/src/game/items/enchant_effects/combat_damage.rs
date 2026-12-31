impl Game<'_> {
    /// `Attributes.MINING_EFFICIENCY` (efficiency), which `Player.getDestroySpeed`
    /// adds to a tool speed above 1: 0 without a player or attribute.
    pub(super) fn mining_efficiency(&mut self) -> f32 {
        self.player
            .as_mut()
            .and_then(|player| player.attribute("minecraft:mining_efficiency").ok())
            .unwrap_or(0.0) as f32
    }
    /// `Player.getDestroySpeed`'s final `Attributes.BLOCK_BREAK_SPEED` factor:
    /// 1.0 by default, so a missing player or attribute changes nothing.
    pub(super) fn block_break_speed(&mut self) -> f32 {
        block_break_speed_factor(
            self.player
                .as_mut()
                .and_then(|p| p.attribute("minecraft:block_break_speed").ok()),
        )
    }
    /// `Attributes.SUBMERGED_MINING_SPEED` (0.2, raised by aqua affinity).
    pub(super) fn submerged_mining_speed(&self) -> f32 {
        let mut total = 0.0;
        for stack in self.armor.iter().flatten() {
            for (attr, _, amount, op) in self.stations().enchantments.attributes(stack) {
                if attr == "minecraft:submerged_mining_speed" && op == "add_multiplied_total" {
                    total += amount;
                }
            }
        }
        (0.2 * (1.0 + total)) as f32
    }
    /// The wear `ItemStack.hurtAndBreak` goes on to apply for `amount` points
    /// on the stack `wearer` wears or uses: what Unbreaking leaves
    /// (`EnchantmentHelper.processDurabilityChange`), then what the item's
    /// parts make of it (`IItemExtension.damageItem`).
    pub(super) fn durability_loss(
        &mut self,
        stack: &ItemStack,
        amount: u32,
        wearer: Wearer,
    ) -> u32 {
        let loss = self.unbreaking_loss(stack, amount);
        if loss == 0 || self.remote.is_some() {
            return loss;
        }
        // A mod's `item_durability_cancel` hears every item's wear, before the item's own parts.
        let loss = self.item_durability_cancel_loss(stack, loss, wearer);
        if loss == 0 {
            return 0;
        }
        // One table lookup tells whether any part of this item listens; with none,
        // the stack is not converted and no host is made.
        if !mod_api::__private::item_listens(mod_api::HookId::DamageItem, &stack.item) {
            return loss;
        }
        self.damage_item_loss(stack, loss, wearer)
    }
    /// `EnchantmentHelper.processDurabilityChange` (unbreaking) for `amount` points.
    fn unbreaking_loss(&mut self, stack: &ItemStack, amount: u32) -> u32 {
        let e = &world_stations!(self).enchantments;
        if !e.has_component(stack, "minecraft:item_damage") {
            return amount;
        }
        let place = self.hit_place(None);
        let ctx = EffectContext {
            place: Some(&place),
            tool: Some(stack),
            items: Some(world_items!(self)),
            ..Default::default()
        };
        e.modify_value(
            Some(stack),
            "minecraft:item_damage",
            &ctx,
            &mut self.world.random,
            amount as f32,
        )
        .max(0.0) as u32
    }
    /// `ItemStack.hurtAndBreak` for the player's `stack`: the wear Unbreaking
    /// leaves, and `ItemDurabilityTrigger` when some is left (`applyDamage`).
    pub(super) fn wear(&mut self, stack: &ItemStack, amount: u32) -> u32 {
        // ItemStack.isDamageableItem: an unbreakable stack, or one without
        // damage/max_damage, takes no wear before Unbreaking or mods are asked.
        let component = |id| stack.data().and_then(|data| data.other(id));
        if component("minecraft:unbreakable").is_some()
            || component("!minecraft:max_damage").is_some()
            || component("!minecraft:damage").is_some()
        {
            return 0;
        }
        let loss = self.durability_loss(stack, amount, Wearer::Player);
        if loss > 0 {
            self.trigger_item_durability(stack, (stack.damage as i32).wrapping_add(loss as i32));
        }
        loss
    }

    /// `getEnchantedDamage - base`: damage bonus of the held weapon against a mob type.
    pub(super) fn enchant_damage_bonus(&mut self, target: &str, victim: Option<u32>) -> f32 {
        self.enchanted_damage(target, 0.0, victim)
    }
    /// `Player.getEnchantedDamage`: `base` run through the held weapon's
    /// damage effects against a mob type.
    pub(super) fn enchanted_damage(&mut self, target: &str, base: f32, victim: Option<u32>) -> f32 {
        let Some(held) = self.held().map(|stack| self.item_combat_stack(stack)) else {
            return base;
        };
        let actors = self
            .player
            .as_ref()
            .and_then(|player| victim.map(|victim| (player.entity_id as u32, victim)));
        self.weapon_enchanted_damage(
            &held,
            actors,
            target,
            &self.stack_melee_damage_type(
                Some(&held),
                self.player
                    .as_ref()
                    .map_or((0.0, false), |p| (p.fall_distance, p.fall_flying)),
                true,
            ),
            base,
            self.player
                .as_ref()
                .map(|p| (p.fall_distance, p.fall_flying)),
        )
    }

    /// Evaluate a pre-hit weapon snapshot with actual actor identities supplied by the hit.
    pub(super) fn weapon_enchanted_damage(
        &mut self,
        held: &ItemStack,
        actors: Option<(u32, u32)>,
        target: &str,
        damage_type: &str,
        base: f32,
        direct_motion: Option<(f64, bool)>,
    ) -> f32 {
        let ctx = EffectContext {
            this: Some(target),
            attacker: Some("minecraft:player"),
            direct_attacker: Some("minecraft:player"),
            is_direct: true,
            damage_type: Some(damage_type),
            direct_motion,
            attacker_motion: direct_motion,
            items: None,
            ..Default::default()
        };
        self.evaluate_weapon_damage(held, actors, ctx, base)
    }

    /// The victim's position for an effect context's ORIGIN, including
    /// another player on the server and non-living targets of a trident.
    pub(in crate::game) fn entity_origin(&self, id: u32) -> Option<[f64; 3]> {
        self.mob_by_id(id)
            .map(|m| [m.position.x, m.position.y, m.position.z])
            .or_else(|| {
                (id == self.own_entity_id() as u32)
                    .then_some(self.player.as_ref())
                    .flatten()
                    .map(|p| [p.position.x, p.position.y, p.position.z])
            })
            .or_else(|| {
                let hub = &self.lan.as_ref()?.hub;
                hub.guests
                    .find_entity(id as i32, |g| hub.here(g))
                    .map(|g| g.position)
            })
            .or_else(|| self.target_position(self.level_entity(id as i32)?))
    }

    /// `Enchantment.entityContext` for the player using an item, or
    /// `damageContext` when that player is the victim.
    pub(super) fn player_enchantment_place(&self) -> LootPlace {
        self.hit_place(self.target_position(super::commands::Target::Player))
    }

    pub(super) fn evaluate_weapon_damage(
        &mut self,
        held: &ItemStack,
        actors: Option<(u32, u32)>,
        ctx: EffectContext<'_>,
        base: f32,
    ) -> f32 {
        // Read effective levels once: get_enchantment_level may itself be mod-provided.
        let levels = held.all_enchantments();
        if levels.is_empty() {
            return base;
        }
        // `Enchantment.damageContext` samples the level at the victim's
        // position. A caller sharing that sample with another effect keeps it.
        let origin = ctx
            .origin
            .or_else(|| ctx.place.and_then(|p| p.origin))
            .or_else(|| actors.and_then(|(_, victim)| self.entity_origin(victim)));
        let sampled = ctx.place.is_none().then(|| self.hit_place(origin));
        let ctx = EffectContext {
            items: Some(world_items!(self)),
            origin,
            place: ctx.place.or(sampled.as_ref()),
            ..ctx
        };
        let custom = self.remote.is_none()
            && self.is_logical_server()
            && world_stations!(self)
                .enchantments
                .has_custom_damage(&levels);
        let actors = actors.filter(|_| custom).and_then(|(attacker, victim)| {
            let epoch = self.native_lifecycle.epoch()?;
            Some((
                mod_api::EntityRef::new(epoch, attacker),
                mod_api::EntityRef::new(epoch, victim),
            ))
        });
        let weapon = actors.and_then(|_| {
            use crate::game::api_values::TryIntoApi;
            held.try_into_api().ok()
        });
        let mut random = self.world.random.clone();
        let value = world_stations!(self).enchantments.modify_damage(
            &levels,
            &ctx,
            &mut random,
            base,
            &mut |slot, config, level, value| {
                let Some(((attacker, victim), weapon)) = actors.zip(weapon.as_ref()) else {
                    return value;
                };
                let Some(effect) = super::mods::ENCHANTMENT_DAMAGE_EFFECTS
                    .get()
                    .and_then(|effects| effects.get(slot))
                else {
                    return value;
                };
                effect.apply(
                    self,
                    &mod_api::EnchantmentDamageContext {
                        attacker: mod_api::LivingRef::new(attacker),
                        victim,
                        weapon,
                        level,
                        config,
                    },
                    value,
                )
            },
        );
        self.world.random = random;
        value
    }
    /// `Mob.doHurtTarget` on the player: with a recorded blow (`motion`
    /// `Some`) the weapon's effects run over the base amount; without, the
    /// event already carries its final amount.
    pub(in crate::game) fn mob_melee_amount_on_player(
        &mut self,
        attacker: u32,
        amount: f32,
        motion: Option<(f64, bool)>,
    ) -> (f32, String) {
        let Some(motion) = motion else {
            return (amount, "minecraft:mob_attack".to_owned());
        };
        let victim = self.player.as_ref().map(|p| p.entity_id as u32);
        self.mob_weapon_damage(attacker, "minecraft:player", victim, amount, motion)
    }
    /// `Mob.doHurtTarget`'s damage: the attacker's held weapon runs
    /// `EnchantmentHelper.modifyDamage` over the base amount
    /// (`getAttributeValue(ATTACK_DAMAGE)`, weapon modifiers included),
    /// every damage-effect enchantment the registry holds — the shipped
    /// Sharpness, Smite and Bane of Arthropods and a datapack's own alike —
    /// then the weapon's `getAttackDamageBonus` is added (a mace's smash
    /// bonus by fall distance, Density included). Returns the amount and
    /// the damage type the weapon's source carries (`minecraft:mace_smash`
    /// for a smash, `minecraft:mob_attack` otherwise). `victim` is the
    /// target's kind id (`"this"` of the effects' contexts); `victim_id`
    /// its entity id when known, for a mod's custom damage effect. A mob
    /// gone, or holding nothing, keeps the base amount. `motion` is the
    /// attacker's fall state when the blow was struck, as the attack event
    /// recorded it: the smash bonus, the damage type and the effects'
    /// `direct_motion` read that, not the fall at delivery, which this
    /// tick's travel has since grown (no landing) or reset (a landing).
    pub(in crate::game) fn mob_weapon_damage(
        &mut self,
        attacker: u32,
        victim: &str,
        victim_id: Option<u32>,
        base: f32,
        motion: (f64, bool),
    ) -> (f32, String) {
        use horizon_client::mobs::finalize as f;
        let Some(m) = self.mobs.iter().find(|m| m.id == attacker) else {
            return (base, "minecraft:mob_attack".into());
        };
        let Some(held) = f::item_stack(m, f::MAINHAND) else {
            return (base, "minecraft:mob_attack".into());
        };
        let kind = m.kind.id.clone();
        let damage_type = self.stack_melee_damage_type(Some(&held), motion, false);
        // The mace bonus and regular damage share the same victim sample.
        let smash = &*held.item == "minecraft:mace" && super::mace::can_smash(motion.0, motion.1);
        let origin = victim_id.and_then(|v| self.entity_origin(v));
        let place = smash.then(|| self.hit_place(origin));
        let ctx = EffectContext {
            place: place.as_ref(),
            this: Some(victim),
            attacker: Some(&kind),
            direct_attacker: Some(&kind),
            is_direct: true,
            damage_type: Some(&damage_type),
            attacker_motion: Some(motion),
            direct_motion: Some(motion),
            origin,
            ..Default::default()
        };
        let actors = victim_id.map(|v| (attacker, v));
        let mut amount = self.evaluate_weapon_damage(&held, actors, ctx, base);
        if smash {
            let ctx = EffectContext {
                items: Some(world_items!(self)),
                ..ctx
            };
            amount += super::mace::stack_smash_damage(
                &world_stations!(self).enchantments,
                &held,
                motion.0,
                &ctx,
                &mut self.world.random,
            );
        }
        (amount, damage_type)
    }
    /// `Mob.doHurtTarget` against a mob victim: `mob_weapon_damage` over
    /// the base amount, with the source's kind replaced by the weapon's
    /// resolved damage type, as `ItemStack.getDamageSource` resolves it
    /// for any victim (a smash is `minecraft:mace_smash`, an item
    /// `damage_type` component's type keeps its kind, an ordinary blow
    /// stays `minecraft:mob_attack`). Without a recorded blow (`motion`), a
    /// mob attacker or a victim still here, the amount and kind stay.
    pub(in crate::game) fn mob_weapon_damage_for_mob(
        &mut self,
        source: Damage,
        target: u32,
        amount: f32,
        motion: Option<(f64, bool)>,
    ) -> (f32, Damage) {
        let attacker = match source.attacker {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        };
        let victim = self
            .mobs
            .iter()
            .find(|m| m.id == target)
            .map(|m| m.kind.id.clone());
        match (attacker, victim, motion) {
            (Some(id), Some(victim), Some(motion)) => {
                let (amount, kind) =
                    self.mob_weapon_damage(id, &victim, Some(target), amount, motion);
                let kind = Self::damage_kind(&self.health_resources.damage, &kind);
                (amount, Damage { kind, ..source })
            }
            _ => (amount, source),
        }
    }
    /// `LivingEntity.postPiercingAttack` for a mob (`Mob.doHurtTarget`'s
    /// last step, unconditional): the `post_piercing_attack` effects of the
    /// weapon in its main hand on itself. Lunge's requirements are read as
    /// the player port reads them — not riding, not fall flying, not in
    /// water, and the food term passes for a non-player — and its effects
    /// (wear, exhaustion, the look impulse, the sound) run from the
    /// definition; exhaustion is a player's side, so a mob skips it.
    pub(in crate::game) fn mob_post_piercing_attack(&mut self, attacker: u32) {
        use horizon_client::mobs::finalize as f;
        let Some(m) = self.mobs.iter().find(|m| m.id == attacker) else {
            return;
        };
        if m.extra.mount.is_some() || m.extra.fall_flying || m.fluids.in_water {
            return;
        }
        let Some(held) = f::item_stack(m, f::MAINHAND) else {
            return;
        };
        let mut effects = Vec::new();
        for (id, level) in held.all_enchantments().iter() {
            let Some(def) = self.stations().enchantments.get(id) else {
                continue;
            };
            for entry in def.effects["minecraft:post_piercing_attack"]
                .as_array()
                .into_iter()
                .flatten()
            {
                effects.push((*level, entry["effect"].clone()));
            }
        }
        for (level, effect) in effects {
            self.apply_mob_piercing_effect(attacker, &effect, level);
        }
    }
    /// One `post_piercing_attack` effect on the mob `attacker`: `AllOf`,
    /// `ChangeItemDamage` (the weapon's wear), `ApplyEntityImpulse` along
    /// its look and `PlaySoundEffect`; `ApplyExhaustion` has no mob side.
    fn apply_mob_piercing_effect(&mut self, attacker: u32, effect: &serde_json::Value, level: u32) {
        use horizon_client::mobs::finalize as f;
        let amount = || level_value(&effect["amount"], level);
        match effect["type"].as_str() {
            Some("minecraft:all_of") => {
                for e in effect["effects"].as_array().into_iter().flatten() {
                    self.apply_mob_piercing_effect(attacker, e, level);
                }
            }
            Some("minecraft:change_item_damage") => {
                self.wear_mob_piece(attacker, f::MAINHAND, amount() as u32)
            }
            Some("minecraft:apply_impulse") => {
                let Some(m) = self.mobs.iter().find(|m| m.id == attacker) else {
                    return;
                };
                let impulse = look_impulse(effect, level, m.yaw, m.head_pitch);
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == attacker) {
                    m.velocity = m.velocity.add_vector(impulse);
                }
            }
            Some("minecraft:play_sound") => {
                let sounds: Vec<&str> = match &effect["sound"] {
                    serde_json::Value::Array(list) => {
                        list.iter().filter_map(|s| s.as_str()).collect()
                    }
                    one => one.as_str().into_iter().collect(),
                };
                let index = (level as usize).saturating_sub(1);
                if let Some(sound) = sounds.get(index.min(sounds.len().saturating_sub(1))) {
                    let float = |key: &str| effect[key].as_f64().unwrap_or(1.0) as f32;
                    if let Some(m) = self.mobs.iter().find(|m| m.id == attacker && !m.silent) {
                        let at = [m.position.x, m.position.y, m.position.z];
                        self.audio
                            .play(sound, Some(at), float("volume"), float("pitch"));
                    }
                }
            }
            _ => {}
        }
    }
    /// `Player.attack`'s extra knockback: `getKnockback` (the ATTACK_KNOCKBACK
    /// attribute, plus the weapon's knockback enchantment, halved) plus 0.5 for a
    /// sprinting full-strength hit, and whether the hit is that knockback attack.
    pub(super) fn extra_knockback(
        &mut self,
        target_kind: &str,
        origin: Option<[f64; 3]>,
        scale: f32,
    ) -> (f32, bool) {
        let sprinting = self.player.as_ref().is_some_and(|p| p.sprinting);
        // LivingEntity.getKnockback: `(float)getAttributeValue(ATTACK_KNOCKBACK)`, which
        // the weapon's knockback enchantment then adds to (EnchantmentHelper.modifyKnockback).
        let base = self
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:attack_knockback").ok())
            .unwrap_or(0.0) as f32;
        let enchanted = match self.held().cloned() {
            Some(held) => {
                let place = self.hit_place(origin);
                let ctx = EffectContext {
                    place: Some(&place),
                    this: Some(target_kind),
                    attacker: Some("minecraft:player"),
                    direct_attacker: Some("minecraft:player"),
                    is_direct: true,
                    items: Some(world_items!(self)),
                    // `Enchantment.modifyKnockback` -> `damageContext`:
                    // ORIGIN is the victim's position.
                    origin,
                    ..Default::default()
                };
                world_stations!(self).enchantments.modify_value(
                    Some(&held),
                    "minecraft:knockback",
                    &ctx,
                    &mut self.world.random,
                    base,
                )
            }
            None => base,
        };
        horizon_client::attack_strength::extra_knockback(enchanted, scale, sprinting)
    }
    /// `causeExtraKnockback`'s direction, `(sin yRot, -cos yRot)` from Mth's
    /// sine table: the target flies where the attacker looks, not away from
    /// it (straight along an axis when the attacker faces one).
    pub(super) fn extra_knockback_direction(&self) -> (f64, f64) {
        use horizon_core::geometry::trig;
        let yaw = f64::from(self.yaw * trig::DEG_TO_RAD);
        (f64::from(trig::sin(yaw)), -f64::from(trig::cos(yaw)))
    }
    /// The attacker's side of `causeExtraKnockback` as the attacking client
    /// sees it after a hit on a mob: the server's player stops sprinting, and
    /// its flag reaches the client. (The server's 0.6 speed cut never does:
    /// the client's own `Player.attack` simulates no hurt on a mob, so it
    /// skips the knockback. A hit on another player does simulate one:
    /// `remote_player_attack`.)
    pub(super) fn stop_sprint_after_extra_knockback(&mut self) {
        if let Some(p) = self.player.as_mut() {
            let _ = p.set_sprinting(false);
        }
    }
}
