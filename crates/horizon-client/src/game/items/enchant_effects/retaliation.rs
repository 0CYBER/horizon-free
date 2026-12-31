impl Game<'_> {
    /// `minecraft:post_attack` explode effects on the attacker (wind burst):
    /// a burst at the player's feet that only knocks back and triggers
    /// blocks (`ExplodeEffect` with `block_interaction: trigger`). The
    /// requirements see the hit's own context (`attacker`/`direct` of the
    /// damage: a melee hit is direct, a trident's is not), as the loop that
    /// called this resolved it.
    pub(super) fn post_attack_bursts(
        &mut self,
        held: &ItemStack,
        victim: &str,
        origin: Option<[f64; 3]>,
        attacker: Option<&str>,
        direct: &str,
    ) {
        let source = HitSource {
            direct: Some(direct),
            // EntityFlagsPredicate.isFlying: gliding or flying.
            direct_motion: self
                .player
                .as_ref()
                .map(|p| (p.fall_distance, p.fall_flying || p.flying)),
            ..Default::default()
        };
        self.post_attack_bursts_from(held, victim, &self.hit_place(origin), attacker, source);
    }
    /// [`Self::post_attack_bursts`] for a hit whose source is already known.
    fn post_attack_bursts_from(
        &mut self,
        held: &ItemStack,
        victim: &str,
        place: &LootPlace,
        attacker: Option<&str>,
        source: HitSource<'_>,
    ) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let feet = [p.position.x, p.position.y, p.position.z];
        let ctx = EffectContext {
            this: Some(victim),
            attacker,
            direct_attacker: source.direct,
            is_direct: source
                .is_direct
                .unwrap_or_else(|| attacker == source.direct),
            items: Some(world_items!(self)),
            this_motion: source.victim_motion,
            attacker_motion: source.attacker_motion,
            direct_motion: source.direct_motion,
            // `Enchantment.damageContext`: ORIGIN is the victim's position.
            origin: place.origin,
            place: Some(place),
            ..Default::default()
        };
        let mut bursts = Vec::new();
        for (id, level) in held.all_enchantments().iter() {
            let Some(def) = world_stations!(self).enchantments.get(id) else {
                continue;
            };
            for effect in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let e = &effect["effect"];
                if effect["enchanted"] != "attacker"
                    || effect["affected"] != "attacker"
                    || e["type"] != "minecraft:explode"
                    || e["block_interaction"] != "trigger"
                {
                    continue;
                }
                let ok = effect.get("requirements").is_none_or(|r| {
                    world_stations!(self).enchantments.condition(
                        r,
                        *level,
                        &ctx,
                        &mut self.world.random,
                    )
                });
                if !ok {
                    continue;
                }
                let radius = horizon_client::enchant::level_value(&e["radius"], *level).max(0.0);
                // ExplosionDamageCalculator.getKnockbackMultiplier: 1 unless given.
                let knockback = if e["knockback_multiplier"].is_null() {
                    1.0
                } else {
                    horizon_client::enchant::level_value(&e["knockback_multiplier"], *level)
                };
                // ExplodeEffect.attribute_to_user: the wielder is the source.
                bursts.push((radius, knockback, e["attribute_to_user"] == true));
            }
        }
        let wielder = self.own_entity_id() as u32;
        for (radius, knockback, attributed) in bursts {
            let cause = super::wind::BurstCause {
                source: attributed.then_some(wielder),
                owner: attributed.then_some(wielder),
            };
            // The wielder the effect is attributed to sets the burst off
            // (`ExplodeEffect`'s `level.explode(entity, ...)`).
            let event = crate::game::sculk::BlastEventSource {
                source: attributed.then_some(horizon_client_core::who::EventSource::Player),
                owner: None,
                guest: self.lan_acting.filter(|_| attributed),
                exploding: false,
                source_bounds: None,
            };
            let _ = self.wind_burst(
                feet,
                radius,
                knockback,
                super::wind::Source::WIND_BURST
                    .with_cause(cause)
                    .with_event(event),
            );
        }
    }
    /// `EnchantmentHelper.doPostAttackEffects`' `VICTIM` loop after the mob
    /// `attacker` hurt the player: Thorns on what the player holds or wears
    /// hurts the mob by `thorns` damage the player caused, so it is knocked
    /// back from the player, turns on them and is theirs to kill.
    pub(super) fn thorns(&mut self, attacker: u32) {
        self.player_thorns(|g, min, max| {
            // DamageEntity: Mth.randomBetween from the hurt entity's own random.
            let Some(index) = g.mob_index.find(&g.mobs, attacker) else {
                g.dragon_thorns(attacker, min, max);
                return;
            };
            let damage = g.mobs[index].random.next_float() * (max - min) + min;
            let Some(p) = g.player.as_ref() else { return };
            let source = Damage {
                kind: DamageKind::Thorns,
                attacker: Some(Who::Player),
                from: Some([p.position.x, p.position.y, p.position.z]),
                attacker_species: None,
                direct: true,
                direct_on_fire: false,
            };
            let alive = g.mobs[index].alive();
            if g.hurt_by_player(index, damage, source) {
                if alive && !g.mobs[index].alive() {
                    g.native_kill_event(index);
                }
                g.remember_mob_player_credit(attacker);
            }
        });
    }
    /// The victim's side of thorns when another player hit this one: the
    /// damage each piece deals that player, rolled from the attacker's own
    /// random (a player's, which no level draw shares).
    pub(super) fn thorns_damage(&mut self) -> Vec<f32> {
        let mut hits = Vec::new();
        self.player_thorns(|_, min, max| {
            hits.push(random_source::entity().next_float() * (max - min) + min);
        });
        hits
    }
    /// `EnchantmentHelper.runIterationOnEquipment` over the player's hands and
    /// armor, in `EquipmentSlot` order, running `Enchantment.doPostAttack` for
    /// the `minecraft:post_attack` effects with `enchanted: victim` and
    /// `affected: attacker` (Thorns): the chance from the level's random
    /// (`Enchantment.damageContext`), then each `damage_entity` handed to `hit` (min,
    /// max) and each `change_item_damage` worn off the piece, in the effect's
    /// order. The attacker being dead stops neither the rolls nor the wear.
    fn player_thorns(&mut self, mut hit: impl FnMut(&mut Self, f32, f32)) {
        // `Enchantment.damageContext`: ORIGIN is the victim's (the player's)
        // position for every piece's requirements.
        let origin = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        let mut place = None;
        for slot in PLAYER_SLOTS {
            let Some(stack) = self.player_slot(slot).clone() else {
                continue;
            };
            let mut effects = Vec::new();
            for (enchantment, level) in stack.enchantments() {
                let Some(def) = world_stations!(self).enchantments.get(enchantment) else {
                    continue;
                };
                // Enchantment.matchingSlot
                let (name, hand) = (
                    slot.name(),
                    matches!(slot, PlayerSlot::Main | PlayerSlot::Off),
                );
                if !def.slots.iter().any(|s| {
                    s == name || s == "any" || (s == "armor" && !hand) || (s == "hand" && hand)
                }) {
                    continue;
                }
                for effect in def.effects["minecraft:post_attack"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if effect["enchanted"] == "victim" && effect["affected"] == "attacker" {
                        effects.push((effect.clone(), *level));
                    }
                }
            }
            for (effect, level) in effects {
                let ctx = EffectContext {
                    place: Some(place.get_or_insert_with(|| self.hit_place(origin))),
                    this: Some("minecraft:player"),
                    items: Some(world_items!(self)),
                    origin,
                    ..Default::default()
                };
                let ok = effect.get("requirements").is_none_or(|r| {
                    world_stations!(self).enchantments.condition(
                        r,
                        level,
                        &ctx,
                        &mut self.world.random,
                    )
                });
                if ok {
                    self.thorns_effect(&effect["effect"], level, slot, &mut hit);
                }
            }
        }
    }
    /// `AllOf.apply`, `DamageEntity.apply` and `ChangeItemDamage.apply` of one
    /// Thorns-like effect of the piece in `slot`.
    fn thorns_effect(
        &mut self,
        effect: &Value,
        level: u32,
        slot: PlayerSlot,
        hit: &mut impl FnMut(&mut Self, f32, f32),
    ) {
        match effect["type"]
            .as_str()
            .map(|t| t.trim_start_matches("minecraft:"))
        {
            Some("all_of") => {
                for e in effect["effects"].as_array().into_iter().flatten() {
                    self.thorns_effect(e, level, slot, hit);
                }
            }
            Some("damage_entity") => {
                let min = level_value(&effect["min_damage"], level);
                let max = level_value(&effect["max_damage"], level);
                hit(self, min, max);
            }
            Some("change_item_damage") => {
                let amount = level_value(&effect["amount"], level) as u32;
                self.wear_player_piece(slot, amount);
            }
            _ => {}
        }
    }
    /// `EnchantmentHelper.doPostAttackEffects` of a mob's spear stab
    /// (`LivingEntity.stabAttack`, only once its damage landed): the
    /// attacker weapon's `minecraft:post_attack` effects on the victim
    /// (ignite, apply_mob_effect), as [`Self::post_attack`] runs them for
    /// the player. The victim's own equipment (Thorns) already ran inside
    /// `mob_attacks_mob`, before this event.
    pub(super) fn stab_post_attack(
        &mut self,
        attacker: u32,
        target: u32,
        damage_type: &'static str,
    ) {
        use horizon_client::mobs::finalize as f;
        let Some(victim_index) = self.mobs.iter().position(|m| m.id == target) else {
            return;
        };
        let (attacker_kind, held) = match self.mobs.iter().find(|m| m.id == attacker) {
            Some(m) => (m.kind.id.clone(), f::item_stack(m, f::MAINHAND)),
            None => return,
        };
        let Some(held) = held else { return };
        let victim_mob = &self.mobs[victim_index];
        let kind = victim_mob.kind.id.clone();
        // `Enchantment.damageContext`: ORIGIN is the victim's position.
        let origin = [
            victim_mob.position.x,
            victim_mob.position.y,
            victim_mob.position.z,
        ];
        let place = self.hit_place(Some(origin));
        let ctx = EffectContext {
            place: Some(&place),
            this: Some(&kind),
            attacker: Some(&attacker_kind),
            direct_attacker: Some(&attacker_kind),
            damage_type: Some(damage_type),
            is_direct: true,
            items: Some(world_items!(self)),
            origin: Some(origin),
            ..Default::default()
        };
        let mut ignite = 0.0f32;
        let mut mob_effects = Vec::new();
        for (id, level) in held.all_enchantments().iter() {
            let Some(def) = world_stations!(self).enchantments.get(id) else {
                continue;
            };
            for effect in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let e = &effect["effect"];
                if effect["enchanted"] != "attacker" || effect["affected"] != "victim" {
                    continue;
                }
                let kind_of = match e["type"].as_str() {
                    Some(k) if k.contains(':') => k.to_owned(),
                    Some(k) => format!("minecraft:{k}"),
                    None => continue,
                };
                // Mod-owned `post_attack` effects already ran once in
                // `mob_attacks_mob` (`mob_weapon_post_attack_on_mob`).
                if !matches!(&*kind_of, "minecraft:ignite" | "minecraft:apply_mob_effect") {
                    continue;
                }
                let mut random = self.world.random.clone();
                let ok = effect.get("requirements").is_none_or(|r| {
                    self.res
                        .stations()
                        .enchantments
                        .condition(r, *level, &ctx, &mut random)
                });
                self.world.random = random;
                if !ok {
                    continue;
                }
                if kind_of == "minecraft:ignite" {
                    ignite =
                        ignite.max(horizon_client::enchant::level_value(&e["duration"], *level));
                } else {
                    mob_effects.push((e.clone(), *level));
                }
            }
        }
        if ignite > 0.0
            && let Some(m) = self.mobs.get_mut(victim_index)
            && !m.kind.flags.fire_immune
        {
            m.ignite_for_ticks((ignite * 20.0) as i32);
        }
        for (effect, level) in mob_effects {
            self.apply_mob_effect(victim_index, &effect, level);
        }
    }
    /// `ItemStack.hurtAndBreak` for what the player has in `slot`: nothing for
    /// an item that takes no wear or a creative player, Unbreaking's share
    /// from the level's random, and a piece worn out leaves the slot.
    fn wear_player_piece(&mut self, slot: PlayerSlot, amount: u32) {
        self.damage_player_equipment(slot.equipment_slot(), amount.min(i32::MAX as u32) as i32);
    }
    /// `EnchantmentHelper.doPostAttackEffectsWithItemSource`'s victim loop:
    /// each equipment slot's chance, damage from the attacker's random, then wear.
    pub(in crate::game) fn mob_post_attack(
        &mut self,
        target: u32,
        attacker: Option<Who>,
        direct: Option<&str>,
        damage_type: Option<&str>,
    ) {
        let source = HitSource {
            direct,
            ..Default::default()
        };
        self.mob_post_attack_from(target, attacker, source, damage_type);
    }
    /// [`Self::mob_post_attack`] for a caller that knows the entities themselves: with a known
    /// `is_direct`, a None `direct` is no direct entity. With a None `is_direct` it is the
    /// attacker, and the types are compared.
    pub(in crate::game) fn mob_post_attack_from(
        &mut self,
        target: u32,
        attacker: Option<Who>,
        source: HitSource<'_>,
        damage_type: Option<&str>,
    ) {
        let attacker_kind = match attacker {
            Some(Who::Player) => self.player.as_ref().map(|_| "minecraft:player".to_owned()),
            Some(Who::Mob(id)) => self
                .mobs
                .iter()
                .find(|m| m.id == id && !m.removed)
                .map(|m| m.kind.id.clone())
                .or_else(|| {
                    self.dragon
                        .get(id)
                        .map(|_| "minecraft:ender_dragon".to_owned())
                }),
            None => None,
        };
        let attacker = attacker.filter(|_| attacker_kind.is_some());
        let (direct, is_direct) = match source.is_direct {
            Some(is_direct) => (source.direct, is_direct),
            None => {
                let direct = source.direct.or(attacker_kind.as_deref());
                let same = direct.is_some() && direct == attacker_kind.as_deref();
                (direct, same)
            }
        };
        use horizon_client::mobs::finalize as f;
        let Some(m) = self.mobs.iter().find(|m| m.id == target) else {
            return;
        };
        let (id, kind) = (m.id, m.kind.id.clone());
        // `Enchantment.damageContext`: ORIGIN is the victim's position.
        let origin = Some([m.position.x, m.position.y, m.position.z]);
        let mut place = None;
        // EquipmentSlot.VALUES: the hands, then the feet up to the head (the
        // body and the saddle keep no enchantments here).
        for slot in [f::MAINHAND, f::OFFHAND, f::FEET, f::LEGS, f::CHEST, f::HEAD] {
            let Some(stack) = self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .and_then(|m| f::item_stack(m, slot))
            else {
                continue;
            };
            let name = MOB_SLOTS[slot];
            let hand = slot == f::MAINHAND || slot == f::OFFHAND;
            let mut effects = Vec::new();
            for (enchantment, level) in stack.enchantments() {
                let Some(def) = world_stations!(self).enchantments.get(enchantment) else {
                    continue;
                };
                // Enchantment.matchingSlot
                if !def.slots.iter().any(|s| {
                    s == name || s == "any" || (s == "armor" && !hand) || (s == "hand" && hand)
                }) {
                    continue;
                }
                for effect in def.effects["minecraft:post_attack"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if effect["enchanted"] == "victim" {
                        effects.push((effect.clone(), *level));
                    }
                }
            }
            for (effect, level) in effects {
                // Enchantment.damageContext: random_chance draws from the level's random.
                let ctx = EffectContext {
                    place: Some(place.get_or_insert_with(|| self.hit_place(origin))),
                    this: Some(&kind),
                    attacker: attacker_kind.as_deref(),
                    direct_attacker: direct,
                    is_direct,
                    this_motion: source.victim_motion,
                    attacker_motion: source.attacker_motion,
                    direct_motion: source.direct_motion,
                    damage_type,
                    items: Some(world_items!(self)),
                    origin,
                    ..Default::default()
                };
                let ok = effect.get("requirements").is_none_or(|r| {
                    world_stations!(self).enchantments.condition(
                        r,
                        level,
                        &ctx,
                        &mut self.world.random,
                    )
                });
                if ok
                    && effect["affected"] == "attacker"
                    && let Some(attacker) = attacker
                {
                    self.victim_effect(&effect["effect"], level, id, slot, attacker);
                }
            }
        }
    }
    /// `DamageEntity.apply`, `ChangeItemDamage.apply` (on the piece) and
    /// `AllOf` for one `post_attack` effect of the piece the mob `wearer` has
    /// in `slot`, on the entity that hit it.
    fn victim_effect(
        &mut self,
        effect: &Value,
        level: u32,
        wearer: u32,
        slot: usize,
        attacker: Who,
    ) {
        match effect["type"]
            .as_str()
            .map(|t| t.trim_start_matches("minecraft:"))
        {
            Some("all_of") => {
                for e in effect["effects"].as_array().into_iter().flatten() {
                    self.victim_effect(e, level, wearer, slot, attacker);
                }
            }
            // DamageEntity.apply: the affected attacker's own random, then
            // hurtServer by a source the wearer caused, from its feet.
            Some("damage_entity") => {
                let min = level_value(&effect["min_damage"], level);
                let max = level_value(&effect["max_damage"], level);
                let random = match attacker {
                    Who::Player => random_source::entity().next_float(),
                    Who::Mob(id) => match self.mob_index.find(&self.mobs, id) {
                        Some(index) => self.mobs[index].random.next_float(),
                        None => match self.dragon_effect_random(id) {
                            Some(random) => random,
                            None => return,
                        },
                    },
                };
                let damage = random * (max - min) + min;
                let Some(m) = self.mobs.iter().find(|m| m.id == wearer) else {
                    return;
                };
                let from = [m.position.x, m.position.y, m.position.z];
                let kind = effect["damage_type"].as_str().unwrap_or("minecraft:thorns");
                match attacker {
                    Who::Player => {
                        self.mob_hits_player_caused(damage, from, kind, Some(wearer));
                    }
                    Who::Mob(id) => {
                        let source = horizon_client::mobs::Damage {
                            kind: Self::damage_kind(&self.health_resources.damage, kind),
                            attacker: Some(Who::Mob(wearer)),
                            from: Some(from),
                            attacker_species: Some(m.species()),
                            direct: true,
                            direct_on_fire: false,
                        };
                        self.mob_hits_mob(id, damage, source);
                    }
                }
            }
            Some("change_item_damage") => {
                let amount = level_value(&effect["amount"], level) as u32;
                self.wear_mob_piece(wearer, slot, amount);
            }
            _ => {}
        }
    }
    /// `ItemStack.hurtAndBreak` with no player for what the mob `id` has in
    /// `slot`: Unbreaking takes its share from the level's random, and a
    /// piece worn out leaves the slot with its break event
    /// (`LivingEntity.onEquippedItemBroken`).
    pub(super) fn wear_mob_piece(&mut self, id: u32, slot: usize, amount: u32) {
        use horizon_client::mobs::finalize as f;
        let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
            return;
        };
        let at = [m.position.x, m.position.y, m.position.z];
        let Some(stack) = f::item_stack(m, slot).filter(|s| {
            amount > 0 && horizon_client::stations::is_damageable(world_items!(self), s)
        }) else {
            return;
        };
        let loss = self.durability_loss(&stack, amount, Wearer::Living(id));
        if loss == 0 {
            return;
        }
        let damage = stack.damage + loss;
        // The stack's own `max_damage` component when it carries one, else
        // its item's (`ItemStack.getMaxDamage`), as the breakage check
        // elsewhere in the game reads it.
        let max = horizon_client::stations::max_damage(world_items!(self), &stack);
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if max > 0 && damage < max as u32 {
            f::set_slot_damage(m, slot, damage);
            return;
        }
        horizon_client::mobs::drops::clear_slot(m, MOB_SLOTS[slot]);
        // LivingEntity.entityEventForEquipmentBreak
        let event = [47, 48, 52, 51, 50, 49][slot];
        self.lan_entity_event(id as i32, event, at);
    }
}
