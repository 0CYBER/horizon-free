// Active status effect ticking, death effects, armor protection, and mod effect hooks.

impl Game<'_> {
    /// `LivingEntity.triggerOnDeathMobEffects` (`onMobRemoved` with the reason
    /// KILLED) for what Oozing, Weaving and Wind Charged do when their bearer
    /// dies. `bearer` is the dying mob's id, none when a player dies; `silent`
    /// whether that source is heard, and `random` the dying mob's own
    /// (`mob.getRandom()`; the world's for the player).
    pub(super) fn effects_on_death(
        &mut self,
        effects: &[&str],
        bounds: Aabb,
        silent: bool,
        bearer: Option<u32>,
        mut random: Option<&mut LegacyRandom>,
    ) {
        let player = bearer.is_none();
        let feet = bounds.bottom_center();
        if effects.contains(&"oozing") {
            // OozingMobEffect.numberOfSlimesToSpawn: two, fewer when the
            // slimes close by already fill the cramming limit.
            let limit = self
                .ui
                .rules
                .int_at(horizon_client::gamerules::vanilla::MAX_ENTITY_CRAMMING);
            let mut count = 2;
            if limit >= 1 {
                let near = bounds.inflate(Vec3::new(2.0, 2.0, 2.0));
                let nearby = self
                    .mobs
                    .iter()
                    .filter(|m| {
                        m.species() == horizon_client::mobs::Species::Slime
                            && Some(m.id) != bearer
                            && m.bounds().intersects(near)
                    })
                    .count()
                    .min(limit as usize) as i32;
                count = (limit - nearby).clamp(0, count);
            }
            for _ in 0..count {
                // spawnSlimeOffspring: a size 2 slime half a block up.
                if let Some(id) = self.spawn_mob(
                    "minecraft:slime",
                    [feet.x, feet.y + 0.5, feet.z],
                    false,
                    super::creatures::SpawnSite::Plain,
                ) && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                {
                    horizon_client::mobs::cube::set_size(m, 2);
                }
            }
        }
        // `WeavingMobEffect.onMobRemoved`: `canEntityGrief` for the dying mob.
        if effects.contains(&"weaving") && (player || self.can_entity_grief(bearer)) {
            self.spawn_cobwebs_around(
                [
                    feet.x.floor() as i32,
                    feet.y.floor() as i32,
                    feet.z.floor() as i32,
                ],
                random.as_deref_mut(),
            );
        }
        if effects.contains(&"wind_charged") {
            // A burst centred at half the height, radius 3 to 5.
            let center = [feet.x, feet.y + bounds.size().y / 2.0, feet.z];
            let r = random.unwrap_or(&mut self.world.random);
            let radius = 3.0 + r.next_float() * 2.0;
            // WindChargedMobEffect: the bearer bursts, a living source.
            let bearer = if player {
                Some(self.own_entity_id() as u32)
            } else {
                bearer
            };
            let cause = super::wind::BurstCause {
                source: bearer,
                owner: bearer,
            };
            // `level.explode(mob, ...)`: the bearer is the explode event's source.
            let event = if player {
                crate::game::sculk::BlastEventSource {
                    guest: self.lan_acting,
                    ..crate::game::sculk::BlastEventSource::of(
                        horizon_client_core::who::EventSource::Player,
                    )
                }
            } else {
                crate::game::sculk::BlastEventSource {
                    source: bearer.map(horizon_client_core::who::EventSource::Mob),
                    ..Default::default()
                }
            };
            let _ = self.wind_burst(
                center,
                radius,
                1.0,
                super::wind::Source::wind_charged(player, silent)
                    .with_cause(cause)
                    .with_event(event),
            );
        }
    }
    /// `WeavingMobEffect.spawnCobwebsRandomlyAround`: two or three cobwebs in
    /// free spaces with a solid floor, picked among 15 random blocks within one
    /// block of `pos`.
    fn spawn_cobwebs_around(&mut self, pos: [i32; 3], mut random: Option<&mut LegacyRandom>) {
        let r = random.as_deref_mut().unwrap_or(&mut self.world.random);
        let wanted = 2 + r.next_int_bound(2).unwrap_or(0) as usize;
        let mut chosen: Vec<[i32; 3]> = Vec::new();
        for _ in 0..15 {
            let r = random.as_deref_mut().unwrap_or(&mut self.world.random);
            let at = [
                pos[0] - 1 + r.next_int_bound(3).unwrap_or(0),
                pos[1] - 1 + r.next_int_bound(3).unwrap_or(0),
                pos[2] - 1 + r.next_int_bound(3).unwrap_or(0),
            ];
            let facts = self.res.facts();
            let here = facts.get(self.world.block(at[0], at[1], at[2]));
            let below = facts.get(self.world.block(at[0], at[1] - 1, at[2]));
            if !chosen.contains(&at)
                && here.replaceable
                && below.sturdy_full & (1 << Direction::Up as u8) != 0
            {
                chosen.push(at);
                if chosen.len() >= wanted {
                    break;
                }
            }
        }
        for at in chosen {
            if self.set_state_named(at, "minecraft:cobweb", &[]).is_ok() {
                self.level_event_at(3018, at, 0);
            }
        }
    }
    /// `InfestedMobEffect.onMobHurt` for the player: from half its height up,
    /// along where it looks.
    pub(super) fn player_infested(&mut self) {
        if let Some(p) = self.player.as_ref() {
            let at = [
                p.position.x,
                p.position.y + f64::from(p.dimensions.height) / 2.0,
                p.position.z,
            ];
            let look = super::pick_view_vector(self.yaw, self.pitch);
            // The player's draws come from the world's random.
            let velocities =
                horizon_client::mobs::infested_silverfish(&mut self.world.random, look);
            self.spawn_infested(at, velocities);
        }
    }
    /// `InfestedMobEffect.spawnSilverfish`: a silverfish at `at` (half the
    /// bearer's height up) for each of the velocities the bearer's random drew
    /// (`horizon_client::mobs::infested_silverfish`).
    pub(super) fn spawn_infested(&mut self, at: [f64; 3], velocities: Vec<Vec3>) {
        for velocity in velocities {
            if let Some(id) = self.spawn_mob(
                "minecraft:silverfish",
                at,
                false,
                super::creatures::SpawnSite::Plain,
            ) && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
            {
                m.velocity = velocity;
            }
            self.audio
                .play("minecraft:entity.silverfish.hurt", Some(at), 1.0, 1.0);
        }
    }
}

/// The player's equipment slots in `EquipmentSlot.VALUES` order, for
/// `EnchantmentHelper.runIterationOnEquipment` (body and saddle hold
/// nothing a player wears).
const PLAYER_EQUIPMENT_SLOTS: [&str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];

/// `EquipmentSlotGroup.test` / `Enchantment.matchingSlot`: whether an
/// enchantment's slot group `group` covers `slot`.
fn slot_group_covers(group: &str, slot: &str) -> bool {
    match group {
        "any" => true,
        "hand" => slot == "mainhand" || slot == "offhand",
        "armor" => matches!(slot, "feet" | "legs" | "chest" | "head" | "body"),
        _ => group == slot,
    }
}

/// Vanilla recomputes `getDamageProtection` per hit against the live level.
/// Bypass the cache when a location check or an environment attribute in
/// the requirements can change independently of the equipment.
pub(super) fn protection_reads_location(
    equipment: &[Option<ItemStack>],
    enchantments: &horizon_items::enchant::Enchantments,
) -> bool {
    fn reads_location(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Array(a) => a.iter().any(reads_location),
            serde_json::Value::Object(o) => match v["type"].as_str().or(v["condition"].as_str()) {
                Some("minecraft:location_check" | "location_check") => true,
                Some("minecraft:random_chance" | "random_chance") => {
                    horizon_client::enchant::chance_uses_place(&v["chance"])
                }
                _ => o.values().any(reads_location),
            },
            _ => false,
        }
    }
    equipment.iter().flatten().any(|stack| {
        stack.all_enchantments().iter().any(|(id, _)| {
            enchantments.get(id).is_some_and(|def| {
                def.effects["minecraft:damage_protection"]
                    .as_array()
                    .is_some_and(|effects| {
                        effects.iter().any(|e| reads_location(&e["requirements"]))
                    })
            })
        })
    })
}

/// Whether armor protects as the armor its protection was last worked out for: the same
/// items, counts and components. The damage (wear) is left out: `getDamageProtection`
/// reads only the enchantments, and every hit wears the armor.
pub(super) fn same_protection_armor(
    cached: &[Option<ItemStack>],
    now: &[Option<ItemStack>],
) -> bool {
    cached.len() == now.len()
        && cached.iter().zip(now).all(|(a, b)| match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => a.item == b.item && a.count == b.count && a.same_extra(b),
            _ => false,
        })
}

impl Game<'_> {
    /// `Arrow.doPostHurtEffects` and `SpectralArrow.doPostHurtEffects`: the
    /// arrow's item gives its target Glowing (spectral) or its potion contents
    /// at the stack's duration scale (a tipped arrow's default is an eighth);
    /// a mob's arrow without such an item (a stray's) carries its own effect.
    /// Instant effects act at once: harming hurts and healing heals, the
    /// other way round for the undead. `AbstractArrow.onHitEntity` asks no
    /// `isAlive`: a target this arrow killed takes them too, for its body's
    /// removal (`LivingEntity.triggerOnDeathMobEffects`).
    pub(super) fn arrow_post_hurt_effects(&mut self, p: &Projectile, who: Who) {
        let from_item = p.arrow.as_ref().map(|a| &a.pickup_item);
        let mut effects: Vec<EffectInstance> = match from_item {
            // SpectralArrow.doPostHurtEffects: Glowing for the arrow's own
            // (saved) Duration, whatever item it holds.
            Some(_) if p.is_spectral_arrow() => {
                let ticks = p.arrow.as_ref().map_or(200, |a| a.spectral_duration);
                vec![EffectInstance::new("glowing", ticks, 0)]
            }
            // `PotionContents.forEachEffect`: each instance's scaled copy, its
            // ambient, particle and icon flags kept.
            Some(s) => {
                let scale = s.potion_duration_scale();
                brewing::contents_instances(s)
                    .into_iter()
                    .map(|e| e.with_scaled_duration(scale))
                    .collect()
            }
            None => Vec::new(),
        };
        if effects.is_empty()
            && let ProjectileKind::Arrow {
                effect: Some((id, ticks)),
                ..
            } = p.kind
            && let Some(e) = brewing::effect(id)
        {
            effects.push(EffectInstance::from_def(e, ticks, 0));
        }
        if effects.is_empty() {
            return;
        }
        match who {
            Who::Player => {
                for e in effects {
                    if brewing::effect(e.id).is_some_and(|d| d.instant) {
                        if let Some(a) = horizon_client::effects::instant(e.id, e.amplifier, 1.0) {
                            self.apply_effect_action(a);
                        }
                    } else {
                        self.add_player_effect(e);
                    }
                }
            }
            Who::Mob(id) => {
                // `LivingEntity.die` ran inside the hurt: the loot and the kill's
                // advancements do not see this arrow's effects on the body.
                if let Some(dying) = self
                    .mobs
                    .iter()
                    .find(|m| m.id == id && !m.alive() && !m.removed)
                    .cloned()
                    && self.died.insert(id)
                {
                    self.mob_died(&dying);
                }
                let Some(i) = self.mobs.iter().position(|m| m.id == id && !m.removed) else {
                    return;
                };
                let inverted = self
                    .res
                    .stations()
                    .enchantments
                    .entity_tags
                    .get("minecraft:inverted_healing_and_harm")
                    .is_some_and(|t| t.contains(&self.mobs[i].kind.id));
                for instance in effects {
                    let (effect, amp, duration) =
                        (instance.id, instance.amplifier, instance.duration);
                    // A mod's `onEffectAdded` may have changed the mobs.
                    let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
                        return;
                    };
                    match effect {
                        "instant_damage" | "instant_health" => {
                            // `LivingEntity.addEffect` refuses nothing here; the
                            // tick hurts with magic (6 << amp) or heals (4 << amp),
                            // the shift masked to five bits as Java's.
                            if (effect == "instant_damage") != inverted {
                                m.damage(
                                    crate::game::entity::damage_level_of!(self, scoped),
                                    6i32.wrapping_shl(amp as u32) as f32,
                                    Damage::of(DamageKind::Magic),
                                );
                            } else {
                                let heal = 4i32.wrapping_shl(amp as u32).max(0);
                                m.heal(&self.loop_context, heal as f32);
                            }
                        }
                        _ => {
                            // `LivingEntity.addEffect` refuses what the mob
                            // cannot be affected by: the borrow ends before
                            // the hook asks, and the mob is found again.
                            let kind = m.kind.id.clone();
                            if self.can_be_affected(Some(id as i32), &kind, effect)
                                && let Some(name) = mob_effect_id(effect)
                            {
                                let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
                                    return;
                                };
                                let new = !m.has_effect(name);
                                let at = [m.position.x, m.position.y, m.position.z];
                                m.add_effect_from(name, instance);
                                if new
                                    && m.has_effect(name)
                                    && let Some(sound) = sound_on_added(name)
                                {
                                    self.audio.play(sound, Some(at), 1.0, 1.0);
                                }
                                self.mod_effect_added(name, Some(id as i32), amp, new);
                                self.effect_added_detail(
                                    name,
                                    Some(id as i32),
                                    amp,
                                    duration,
                                    new,
                                    "unknown",
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    pub(super) fn apply_effect_action(&mut self, action: EffectAction) {
        self.apply_effect_action_by(action, 0, false);
    }
    /// [`Self::apply_effect_action`] of an effect the entity `causing` put on them (0 for none);
    /// `living_cause` when that is a mob, whose damage the difficulty scales
    /// (`DamageSource.scalesWithDifficulty`). True when it hurt them in a way that knocks back,
    /// which the caller does, as it knows from where.
    fn apply_effect_action_by(
        &mut self,
        action: EffectAction,
        causing: i32,
        living_cause: bool,
    ) -> bool {
        let action = match action {
            EffectAction::Heal(mut amount) => {
                if let Some(player) = self.player.as_ref() {
                    let mut cancel = false;
                    let view = horizon_client::health::LiveEntityView::player(
                        player,
                        // The effect tick holds the list while it heals: the status has it.
                        Some(self.potions.effects.list.as_slice()).filter(|l| !l.is_empty()),
                    );
                    horizon_client::hunger::native_living_heal(
                        &self.loop_context,
                        player.entity_id as u32,
                        &view,
                        &mut amount,
                        &mut cancel,
                    );
                    if cancel {
                        return false;
                    }
                    horizon_client::hunger::native_living_heal_cause(
                        &self.loop_context,
                        player.entity_id as u32,
                        "magic",
                        amount,
                    );
                }
                EffectAction::Heal(amount)
            }
            action => action,
        };
        let rules = self.world.health_rules;
        let Some(p) = self.player.as_mut() else {
            self.combat.forget_noted(false);
            return false;
        };
        let mut shoulders_to_remove = false;
        let mut knockback = false;
        match action {
            EffectAction::Heal(amount) => {
                let max = p.attribute("minecraft:max_health").unwrap_or(20.0) as f32;
                let h = p.health.health();
                if h > 0.0 {
                    let _ = p.set_health((h + amount).min(max), false);
                }
            }
            EffectAction::Hurt(source, amount) => {
                let events_before = p.events.len();
                let source_id = self.motion.health.damage.id(source);
                if let Some(id) = source_id
                    && let Ok(o) = p.hurt_caused_by(
                        crate::game::entity::damage_level_of!(self, scoped on player),
                        &self.motion.health,
                        rules,
                        id,
                        amount,
                        None,
                        living_cause,
                        causing,
                        false,
                    )
                {
                    shoulders_to_remove = o.shoulders_to_remove;
                    knockback = o.knockback;
                }
                let recorded =
                    super::combat::hit_recorded(p.events.get(events_before..), source_id);
                self.combat.finish_hit(source, recorded);
            }
            EffectAction::Poison => {
                if p.health.health() > 1.0
                    && let Some(id) = self.health_resources.damage.id("minecraft:magic")
                    && let Ok(o) = p.hurt_blocking(
                        crate::game::entity::damage_level_of!(self, scoped on player),
                        &self.motion.health,
                        rules,
                        id,
                        1.0,
                        None,
                    )
                {
                    shoulders_to_remove = o.shoulders_to_remove;
                }
            }
            EffectAction::Freeze => {
                // FreezingMobEffect.applyEffectTick -> Entity.freezeForTicks(1),
                // which asks canFreeze (not on fire, no freeze-immune wearables).
                if p.can_freeze() {
                    p.ticks_frozen = (p.ticks_frozen + 1)
                        .min(crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE);
                }
            }
            EffectAction::Exhaust(amount) => {
                p.cause_food_exhaustion(amount);
            }
            EffectAction::Eat(nutrition, saturation) => {
                let food = &mut p.health.food;
                food.food = (food.food + nutrition).clamp(0, 20);
                food.saturation = (food.saturation + nutrition as f32 * saturation * 2.0)
                    .clamp(0.0, food.food as f32);
            }
        }
        // The effect's `hurtServer` attempt reached `removeEntitiesOnShoulder`
        // (offset 48) before any refusal.
        if shoulders_to_remove {
            self.remove_entities_on_shoulder();
            // Already respawned inside the hit: clear the body's record of
            // the same step (see `hurt_player_equipment`).
            if let Some(p) = self.player.as_mut() {
                p.shoulder_removal_pending = false;
            }
        }
        self.wake_hurt_sleeper();
        knockback
    }
    /// The local player's effects (`tick_mob_effects`), then the potions
    /// in flight, which a server without a local player still has. A frozen
    /// tick (`/tick freeze`) leaves the potions where they are
    /// (`TickRateManager.isEntityFrozen`); players' effects still run.
    pub(super) fn tick_effects(&mut self, running: bool) {
        self.tick_player_hurt_target(None);
        self.tick_mob_effects();
        if running {
            self.tick_thrown_potions();
            self.tick_potion_clouds();
        }
    }
    /// `LivingEntity.tickEffects` (server side) for `self.player`, the local
    /// player or a guest acting (`as_guest`), then its attribute modifiers
    /// and status flags.
    pub(super) fn tick_mob_effects(&mut self) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        if player.health.dead_or_dying() {
            // LivingEntity.die → removeAllEffects. Vanilla runs the effects
            // that act on death (`onMobRemoved`) when the dead player is
            // removed, up to 20 ticks later; here it is as the effects go.
            let w = f64::from(player.dimensions.width) / 2.0;
            let bounds = Aabb::new(
                Vec3::new(
                    player.position.x - w,
                    player.position.y,
                    player.position.z - w,
                ),
                Vec3::new(
                    player.position.x + w,
                    player.position.y + f64::from(player.dimensions.height),
                    player.position.z + w,
                ),
            );
            let ids: Vec<&'static str> = self.potions.effects.list.iter().map(|e| e.id).collect();
            self.potions.effects.clear();
            if !ids.is_empty() {
                self.effects_on_death(&ids, bounds, self.player_silent(), None, None);
            }
        }
        // The omens act from inside the effect tick (BadOmenMobEffect,
        // RaidOmenMobEffect), as a content mod's effects do.
        let absorption_empty = self
            .player
            .as_ref()
            .is_some_and(|p| p.health.absorption() <= 0.0);
        let mut effects = std::mem::take(&mut self.potions.effects);
        // `MobEffectEvent.Expired`: ask before the pass, for the effects at
        // zero ticks and the ones reaching it in this pass (the last tick of
        // their countdown); a canceled expiry keeps the effect at no ticks,
        // asking again next tick. Only on the server, where the effects tick.
        let keep_expired: Vec<&'static str> = if self.remote.is_none() {
            let player = self.effect_living_ref(None);
            effects
                .list
                .iter()
                .filter(|e| matches!(e.duration, 0 | 1))
                .filter(|e| {
                    let Some(player) = player else {
                        return false;
                    };
                    let mut cancel = false;
                    self.native_mob_effect_expired(
                        player,
                        mod_api::__private::effect_key_by_index(
                            e.registry_index.expect("active effect registry index"),
                        )
                        .expect("effects resolved at load"),
                        e.amplifier,
                        &mut cancel,
                    );
                    cancel
                })
                .map(|e| e.id)
                .collect()
        } else {
            Vec::new()
        };
        let active_effects: Vec<mod_api::EffectKey> = effects
            .list
            .iter()
            .filter_map(|e| {
                e.registry_index
                    .and_then(mod_api::__private::effect_key_by_index)
            })
            .collect();
        let (actions, raid_omen_added) = effects.tick_with(
            &mut |e, t, actions, dispatch| {
                for action in actions.drain(..) {
                    self.apply_effect_action(action);
                }
                if !dispatch {
                    return OmenTick::Continue;
                }
                if !brewing::is_mod_effect(e.id) {
                    self.omen_tick(e)
                } else {
                    let Some(player) = self.player.as_mut() else {
                        return OmenTick::Remove;
                    };
                    let Some(epoch) = self.native_lifecycle.epoch() else {
                        return OmenTick::Continue;
                    };
                    let holder = LivingRef::new(EntityRef::new(epoch, player.entity_id as u32));
                    let health = player.health.health();
                    let max_health =
                        player.attribute("minecraft:max_health").unwrap_or(20.0) as f32;
                    let food = &player.health.food;
                    let food = Some(PlayerFood::from(mod_api::__private::built::PlayerFood {
                        level: food.food,
                        saturation: food.saturation,
                        exhaustion: food.exhaustion,
                    }));
                    let (keep, changes) = self.mod_effect_tick(
                        mod_api::__private::effect_key_by_index(
                            e.registry_index.expect("active effect registry index"),
                        )
                        .expect("effects resolved at load"),
                        None,
                        t,
                        e.amplifier,
                        holder,
                        health,
                        max_health,
                        food,
                        &active_effects,
                    );
                    let registry = &self.motion.health.damage;
                    actions.extend(changes.into_iter().filter_map(|change| {
                        match change {
                            EffectTickChange::Heal(amount) => Some(EffectAction::Heal(amount)),
                            // An unregistered damage type hurts nothing.
                            EffectTickChange::Hurt(source, amount) => {
                                NamedDamage::registered(registry, &source)
                                    .map(|damage| EffectAction::Hurt(damage.name, amount))
                            }
                            EffectTickChange::AddExhaustion(amount) => {
                                Some(EffectAction::Exhaust(amount))
                            }
                            EffectTickChange::Eat(nutrition, saturation) => {
                                Some(EffectAction::Eat(nutrition, saturation))
                            }
                            // A mob's: a player has no navigation or target, and
                            // its client owns its movement.
                            EffectTickChange::SetDeltaMovement(_)
                            | EffectTickChange::StopNavigation
                            | EffectTickChange::SetTarget(_) => None,
                            _ => unreachable!("EffectTickChange: unhandled variant"),
                        }
                    }));
                    if keep {
                        OmenTick::Continue
                    } else {
                        OmenTick::Remove
                    }
                }
            },
            absorption_empty,
            &keep_expired,
        );
        self.potions.effects = effects;
        if raid_omen_added {
            self.raid_omen_added();
        }
        for action in actions {
            self.apply_effect_action(action);
        }
        self.turtle_helmet_tick();
        self.apply_effect_status();
    }
    /// `Player.tick` -> `turtleHelmetTick`: with a turtle helmet on the head
    /// and the eyes out of the water, Water Breathing for 200 ticks (no
    /// particles, an icon).
    fn turtle_helmet_tick(&mut self) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let eye_y = p.position.y + f64::from(p.dimensions.eye_height);
        if !p.health.dead_or_dying()
            && self.armor[0]
                .as_ref()
                .is_some_and(|s| &*s.item == "minecraft:turtle_helmet")
            && !self.eye_in_water(p.position.x, eye_y, p.position.z)
        {
            let mut effect = EffectInstance::new("water_breathing", 200, 0);
            effect.visible = false;
            self.potions.effects.add(effect);
        }
    }
    /// A client's own effects (`LivingEntity.tickEffects` on the client,
    /// `MobEffectInstance.tickClient`): they count down and blend, and the
    /// server removes them. Their modifiers and flags move the predicted
    /// player.
    pub(super) fn tick_client_effects(&mut self) {
        client_tick_effects(&mut self.potions.effects, &mut self.sculk.darkness);
        self.apply_effect_status();
    }
    /// Add an active effect to the player and update attributes / absorption.
    /// `LivingEntity.canBeAffected` with the `mob_effect_applicable` hook:
    /// the event fires first, for every effect, and `Allow` or `Deny`
    /// decides; unanswered, the vanilla tag check runs. `entity` is a mob's
    /// `Entity.getId`, None for the player.
    pub(super) fn can_be_affected(
        &mut self,
        entity: Option<i32>,
        kind: &str,
        effect: &str,
    ) -> bool {
        let key = brewing::effect(effect)
            .and_then(|def| mod_api::__private::effect_key_by_index(def.index));
        self.can_be_affected_resolved(entity, kind, effect, key)
    }

    /// The validated registry path, also used by native operations without parsing a name again.
    pub(super) fn can_be_affected_resolved(
        &mut self,
        entity: Option<i32>,
        kind: &str,
        effect: &str,
        key: Option<mod_api::EffectKey>,
    ) -> bool {
        let mut answered = None;
        if let Some(living) = self.effect_living_ref(entity)
            && let Some(key) = key
        {
            self.native_mob_effect_applicable(living, key, &mut answered);
        }
        match answered {
            Some(EffectApplicable::Allow) => true,
            Some(EffectApplicable::Deny) => false,
            // An unanswered hook, or a future variant, defers to the
            // vanilla tag check.
            _ => mob_can_be_affected(&self.res.stations().enchantments.entity_tags, kind, effect),
        }
    }
    pub(super) fn add_player_effect(&mut self, effect: EffectInstance) -> bool {
        self.add_player_effect_by(effect, "unknown")
    }
    /// `add_player_effect` with the cause the added-effect detail hook reports.
    pub(super) fn add_player_effect_by(&mut self, effect: EffectInstance, cause: &str) -> bool {
        // `LivingEntity.addEffect` refuses what cannot affect the entity;
        // players pass the tag check, but the `mob_effect_applicable` hook
        // is asked for every add.
        let key = effect
            .registry_index
            .and_then(mod_api::__private::effect_key_by_index);
        if !self.can_be_affected_resolved(None, "minecraft:player", effect.id, key) {
            return false;
        }
        let id = effect.id;
        let amp = effect.amplifier;
        let ticks = effect.duration;
        let new = self.potions.effects.get(id).is_none();
        let changed = self.potions.effects.add(effect);
        self.apply_effect_status();
        // MobEffect.onEffectAdded: an omen's sound when it is new, at the
        // player's feet (#11373).
        if new
            && changed
            && let Some(sound) = sound_on_added(id)
            && let Some(p) = self.player.as_ref()
        {
            let at = [p.position.x, p.position.y, p.position.z];
            self.audio.play(sound, Some(at), 1.0, 1.0);
        }
        if id == "absorption"
            && let Some(p) = self.player.as_mut()
        {
            let target = 4.0 * (amp + 1) as f32;
            let current = p.health.absorption();
            let _ = p.set_health(current.max(target), true);
        }
        if let Some(key) = key {
            self.mod_effect_added_resolved(key, None, amp, new);
        }
        self.effect_added_detail(id, None, amp, ticks, new, cause);
        changed
    }
    /// Removes one effect, or all effects, and refreshes the player's derived state.
    pub(super) fn remove_player_effects(&mut self, effect: Option<usize>) -> bool {
        let before = self.potions.effects.list.len();
        let mut index = 0;
        while index < self.potions.effects.list.len() {
            let current = &self.potions.effects.list[index];
            // The one being removed, or all of them when `effect` is None.
            if effect.is_some_and(|index| current.registry_index != Some(index)) {
                index += 1;
                continue;
            }
            let amplifier = current.amplifier;
            // `MobEffectEvent.Remove`: refusing the removal keeps it, and the
            // next one is asked with this one still in place, as in vanilla.
            let mut cancel = false;
            if let Some(living) = self.effect_living_ref(None) {
                self.native_mob_effect_remove(
                    living,
                    mod_api::__private::effect_key_by_index(
                        current
                            .registry_index
                            .expect("active effect registry index"),
                    )
                    .expect("effects resolved at load"),
                    amplifier,
                    &mut cancel,
                );
            }
            if cancel {
                index += 1;
            } else {
                self.potions.effects.list.remove(index);
            }
        }
        let changed = self.potions.effects.list.len() != before;
        if changed {
            self.apply_effect_status();
        }
        changed
    }
    /// `LivingEntity.addEffect` for a content mod's effect: its
    /// `onEffectAdded` when it is new, then its `onEffectStarted`, on a
    /// server. `entity` is a mob's id, None for the player.
    pub(super) fn mod_effect_added(
        &mut self,
        effect: &str,
        entity: Option<i32>,
        amplifier: i32,
        new: bool,
    ) {
        if let Some(effect) = brewing::effect(effect)
            .and_then(|def| mod_api::__private::effect_key_by_index(def.index))
        {
            self.mod_effect_added_resolved(effect, entity, amplifier, new);
        }
    }
    /// Dispatch an already resolved effect's added notices, without a registry name lookup.
    pub(super) fn mod_effect_added_resolved(
        &mut self,
        effect: mod_api::EffectKey,
        entity: Option<i32>,
        amplifier: i32,
        new: bool,
    ) {
        if self.remote.is_none()
            && mod_api::__private::effect_index(effect)
                .and_then(horizon_client_core::potions::effect_by_index)
                .is_some_and(|def| def.index >= brewing::EFFECTS.len())
        {
            if new {
                self.native_on_effect_added(effect, entity, amplifier);
            }
            self.native_mob_effect_added(effect, entity, amplifier);
        }
    }
    /// `MobEffectInstance.tickServer` for a content mod's effect: its
    /// `shouldApplyEffectTickThisTick`, then its `applyEffectTick`, which
    /// may end it. Whether it stays.
    pub(in crate::game) fn mod_effect_tick(
        &self,
        effect: mod_api::EffectKey,
        entity: Option<i32>,
        tick_count: i32,
        amplifier: i32,
        holder: LivingRef,
        health: f32,
        max_health: f32,
        food: Option<PlayerFood>,
        active_effects: &[mod_api::EffectKey],
    ) -> (bool, Vec<EffectTickChange>) {
        let mut apply = false;
        self.native_should_apply_effect_tick_this_tick(effect, tick_count, amplifier, &mut apply);
        let mut keep = true;
        let mut changes = Vec::new();
        if apply {
            if let Some(owner) = mod_api::__private::effect_index(effect)
                .and_then(horizon_client_core::potions::effect_by_index)
                .and_then(|def| def.owner)
            {
                mod_api::__private::set_effect_owner(effect, owner);
            }
            let _active = mod_api::__private::scope_active_tick_effects(active_effects);
            self.native_apply_effect_tick(mod_api::__private::ApplyEffectTickCall {
                effect,
                dimension: self.dim.id(),
                entity,
                amplifier,
                holder,
                health,
                max_health,
                food,
                changes: &mut changes,
                keep: &mut keep,
            });
        }
        (keep, changes)
    }
    /// The effects' attribute modifiers, armor protection and status flags
    /// on `self.player`.
    pub(super) fn apply_effect_status(&mut self) {
        // LivingEntity.onEffectAdded, onEffectUpdated and onEffectsRemoved
        // change the attributes on a server only. A server's client has the
        // modifiers its ClientboundUpdateAttributesPacket sends, which comes a
        // tick after the effect's own packet when the effect starts or ends in
        // the player's tick (ServerPlayer.doTick runs after the tick's
        // sendDirtyEntityData). Its own would slow it a tick before the
        // server's player when Speed runs out (#12040).
        if self.remote.is_some() {
            self.potions.applied.clear();
        }
        if self.remote.is_none()
            && !self.potions.effects.modifiers_match(&self.potions.applied)
            && let Some(p) = self.player.as_mut()
        {
            let modifiers = self.potions.effects.modifiers();
            for (attr, id, _, op) in &self.potions.applied {
                let _ = p.set_modifier_unclamped(attr, id, 0.0, op, false);
            }
            for (attr, id, amount, op) in &modifiers {
                let _ = p.set_modifier_unclamped(attr, id, *amount, op, true);
            }
            // onAttributeUpdated, once the batch settled: a lost health_boost
            // or absorption.
            let _ = p.clamp_health_to_max();
            self.potions.applied = modifiers;
        }
        self.refresh_armor_protection();
        let mut status = self.potions.effects.status();
        if let Some(p) = self.player.as_mut() {
            status.protection = std::mem::take(&mut p.status.protection);
            p.status = status;
        }
    }
    /// `EnchantmentHelper.getDamageProtection` after equipment changes. This
    /// does not tick effects or clear absorption while a hit is in progress.
    pub(in crate::game) fn refresh_armor_protection(&mut self) {
        // `EnchantmentHelper.runIterationOnEquipment`: every
        // `EquipmentSlot.VALUES` the player has (mainhand, offhand, feet,
        // legs, chest, head), each enchantment only in a slot group it
        // works in (`Enchantment.matchingSlot`) — a protection enchantment
        // on the held sword counts, and one held out of its slot does not.
        // Recomputed on an equipment change: a change of the enchantments,
        // not the wear every hit puts on the armor.
        let equipment: [Option<ItemStack>; 6] = [
            self.inventory[self.selected].clone(),
            self.offhand.clone(),
            self.armor[3].clone(),
            self.armor[2].clone(),
            self.armor[1].clone(),
            self.armor[0].clone(),
        ];
        // A location-gated effect reads where the player stands now, so
        // its table is never served from the cache (see
        // `protection_reads_location`).
        let gated = protection_reads_location(&equipment, &self.stations().enchantments);
        if gated
            || !self
                .potions
                .protection_for
                .as_ref()
                .is_some_and(|(generation, cached)| {
                    *generation == self.damage_tag_generation
                        && same_protection_armor(cached, &equipment)
                })
        {
            // `Enchantment.damageContext`: ORIGIN (and its captured place)
            // is the player's position, so a location-gated protection
            // effect reads the level it lands in.
            let place = self
                .player
                .as_ref()
                .map(|p| self.loot_place_at([p.position.x, p.position.y, p.position.z], None));
            let mut table = Vec::new();
            let e = &self.stations().enchantments;
            let mut random = horizon_core::random::LegacyRandom::new(0);
            for (_, def) in self.health_resources.damage.entries() {
                let ctx = horizon_client::enchant::EffectContext {
                    items: Some(self.items()),
                    damage_type: Some(&def.name),
                    this: Some("minecraft:player"),
                    origin: place.as_ref().and_then(|p| p.origin),
                    place: place.as_ref(),
                    ..Default::default()
                };
                let mut total = 0.0f32;
                for (stack, slot) in equipment.iter().zip(PLAYER_EQUIPMENT_SLOTS) {
                    let Some(stack) = stack else { continue };
                    for (id, level) in stack.all_enchantments().iter() {
                        let Some(enchantment) = e.get(id) else {
                            continue;
                        };
                        if !enchantment
                            .slots
                            .iter()
                            .any(|group| slot_group_covers(group, slot))
                        {
                            continue;
                        }
                        total += e.modify_value_with(
                            id,
                            *level,
                            "minecraft:damage_protection",
                            &ctx,
                            &mut random,
                            0.0,
                        );
                    }
                }
                if total > 0.0 {
                    table.push((def.name.clone(), total));
                }
            }
            self.potions.protection_for = Some((self.damage_tag_generation, equipment.to_vec()));
            if let Some(p) = self.player.as_mut() {
                p.status.protection = table;
            }
        }
    }
}

/// A mob's content mod effects tick in its own tick (`ai::tick_effects`).
impl horizon_client::mobs::ModEffectTicks for Game<'_> {
    fn tick_mod_effect(
        &self,
        world: Option<&horizon_client::mobs::MobWorld<'_>>,
        level: &mut DamageLevel<'_>,
        effect: usize,
        mob: &mut Mob,
        tick_count: i32,
        amplifier: i32,
    ) -> bool {
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return true;
        };
        let holder = LivingRef::new(EntityRef::new(epoch, mob.id));
        let Some(effect) = mod_api::__private::effect_key_by_index(effect) else {
            return true;
        };
        let active_effects: Vec<mod_api::EffectKey> = mob
            .extra
            .effects
            .iter()
            .filter_map(|e| {
                e.registry_index
                    .and_then(mod_api::__private::effect_key_by_index)
                    .or_else(|| mod_api::__private::effect_key(e.id))
            })
            .collect();
        let (keep, changes) = self.mod_effect_tick(
            effect,
            Some(mob.id as i32),
            tick_count,
            amplifier,
            holder,
            mob.health,
            mob.attrs.max_health,
            None,
            &active_effects,
        );
        for change in changes {
            match change {
                EffectTickChange::Heal(amount) => mob.heal(&self.loop_context, amount),
                // An unregistered damage type hurts nothing.
                EffectTickChange::Hurt(source, amount) => {
                    let registry = &self.motion.health.damage;
                    if registry.id(&source).is_some() {
                        let kind = Self::damage_kind(registry, &source);
                        mob.damage(level, amount, Damage::of(kind));
                    }
                }
                EffectTickChange::SetDeltaMovement([x, y, z]) => {
                    if [x, y, z].iter().all(|v| v.is_finite()) {
                        mob.velocity = Vec3::new(x, y, z);
                    }
                }
                EffectTickChange::StopNavigation => mob.nav_stop(),
                EffectTickChange::SetTarget(target) => {
                    if let Some(world) = world {
                        self.set_mob_target(mob, world, target);
                    }
                }
                _ => {}
            }
        }
        keep
    }
    fn effect_expired(&self, mob: u32, effect: usize, amplifier: i32, cancel: &mut bool) {
        if let Some(living) = self.effect_living_ref(Some(mob as i32))
            && let Some(effect) = mod_api::__private::effect_key_by_index(effect)
        {
            self.native_mob_effect_expired(living, effect, amplifier, cancel);
        }
    }
}

/// `LivingEntity.tickEffects` on a client: each `MobEffectInstance.tickClient`
/// counts its effect down, then ticks its `BlendState`. The darkness effect's
/// is the fade `darkness_lighting` and `darkness_fog` draw; the integrated
/// level's `tick_sculk_entities` is not run for a server's client (arismoko/horizon#3393).
fn client_tick_effects(effects: &mut PlayerEffects, darkness: &mut (f32, f32)) {
    for e in &mut effects.list {
        e.tick_client();
    }
    *darkness = super::sculk::darkness_blend_tick(effects, *darkness);
}
