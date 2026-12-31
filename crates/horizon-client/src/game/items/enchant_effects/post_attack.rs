impl Game<'_> {
    /// `EnchantmentHelper.doPostAttackEffectsWithItemSource` after a successful
    /// melee hit (`Player.itemAttackInteraction`, the sweep's
    /// `doPostAttackEffects`): the victim's equipment first (Thorns), then the
    /// attacker's weapon on the victim (fire aspect, bane of arthropods, custom
    /// post-attack effects, and wind burst).
    pub(super) fn post_attack(
        &mut self,
        mob: usize,
        weapon: Option<&ItemStack>,
        damage_type: &str,
    ) {
        if let Some(id) = self.mobs.get(mob).map(|m| m.id) {
            self.mob_post_attack(
                id,
                Some(Who::Player),
                Some("minecraft:player"),
                Some(damage_type),
            );
        }
        let Some(held) = weapon.cloned().or_else(|| self.held().cloned()) else {
            return;
        };
        let Some(id) = self.mobs.get(mob).map(|m| m.id) else {
            return;
        };
        self.item_post_attack(
            &held,
            Who::Mob(id),
            Some(Who::Player),
            "minecraft:player",
            damage_type,
            true,
        );
    }
    /// `EnchantmentHelper.doPostAttackEffectsWithItemSourceOnBreak`'s
    /// attacker loop for one weapon `stack` (a melee weapon, a thrown
    /// trident's item): its `enchanted: attacker`, `affected: victim`
    /// effects on the victim (a melee weapon's fire aspect ignite or bane
    /// mob effect; from an owned trident both refuse, each requiring a
    /// direct source, while a datapack effect without that requirement
    /// applies), and its bursts on the attacker when `bursts` (the attacker
    /// is this game's player) says they land here. No resolved attacker
    /// (`None` or an owner that no longer resolves, an ownerless trident)
    /// still runs the item's loop, with the direct entity itself as the
    /// causing one — vanilla's `trident(this, owner == null ? this :
    /// owner)` — so the source is direct and fire aspect applies. A mod's
    /// own kind answers only through the `enchant_effect` /
    /// `enchant_effect_v2` hooks, whose acting player is the weapon's owner:
    /// a mob-owned or ownerless hit queues none here.
    pub(in crate::game) fn item_post_attack(
        &mut self,
        stack: &ItemStack,
        victim: Who,
        attacker: Option<Who>,
        direct: &str,
        damage_type: &str,
        bursts: bool,
    ) {
        let source = HitSource {
            direct: Some(direct),
            direct_motion: self
                .player
                .as_ref()
                .filter(|_| direct == "minecraft:player")
                .map(|p| (p.fall_distance, p.fall_flying || p.flying)),
            ..Default::default()
        };
        self.item_post_attack_from(stack, victim, attacker, source, damage_type, bursts);
    }
    /// [`Self::item_post_attack`] for a caller that knows the entities themselves and may have no
    /// direct one. A None `is_direct` compares the types.
    pub(in crate::game) fn item_post_attack_from(
        &mut self,
        stack: &ItemStack,
        victim: Who,
        attacker: Option<Who>,
        source: HitSource<'_>,
        damage_type: &str,
        bursts: bool,
    ) {
        let direct = source.direct;
        let Who::Mob(victim_id) = victim else {
            return;
        };
        let Some(mob) = self.mobs.iter().position(|m| m.id == victim_id) else {
            return;
        };
        let kind = canonical_entity_id(&self.mobs[mob].kind.id).into_owned();
        let origin = Some([
            self.mobs[mob].position.x,
            self.mobs[mob].position.y,
            self.mobs[mob].position.z,
        ]);
        let place = self.hit_place(origin);
        let levels = stack.all_enchantments();
        let attacker_kind = match attacker {
            Some(Who::Player) => Some("minecraft:player".to_owned()),
            Some(Who::Mob(id)) => self
                .mobs
                .iter()
                .find(|m| m.id == id && !m.removed)
                .map(|m| canonical_entity_id(&m.kind.id).into_owned())
                .or_else(|| {
                    self.dragon
                        .get(id)
                        .map(|_| "minecraft:ender_dragon".to_owned())
                })
                // An owner that no longer resolves: the direct entity is
                // the causing one, as for an ownerless trident below.
                .or_else(|| direct.map(str::to_owned)),
            // No resolved attacker: vanilla builds the source with the
            // direct entity as its own causing entity, so it is direct.
            None => direct.map(str::to_owned),
        };
        let is_direct = source
            .is_direct
            .unwrap_or_else(|| attacker_kind.as_deref() == direct);
        let ctx = EffectContext {
            place: Some(&place),
            this_motion: source.victim_motion,
            attacker_motion: source.attacker_motion,
            direct_motion: source.direct_motion,
            this: Some(&kind),
            attacker: attacker_kind.as_deref(),
            direct_attacker: direct,
            is_direct,
            damage_type: Some(damage_type),
            items: Some(world_items!(self)),
            // `Enchantment.damageContext`: ORIGIN is the victim's position.
            origin,
            ..Default::default()
        };
        // minecraft:post_attack effects of the attacker's weapon on the victim:
        // ignite (fire aspect), apply_mob_effect (bane of arthropods), and mod-owned kinds.
        let mut random = self.world.random.clone();
        let out = weapon_post_attack(
            &world_stations!(self).enchantments,
            &levels,
            &ctx,
            &mut random,
            true,
        );
        self.world.random = random;
        if out.ignite > 0.0
            && let Some(m) = self.mobs.get_mut(mob)
            && !m.kind.flags.fire_immune
        {
            m.ignite_for_ticks((out.ignite * 20.0) as i32);
        }
        for (effect, level) in out.mob_effects {
            self.apply_mob_effect(mob, &effect, level);
        }
        if matches!(attacker, Some(Who::Player)) {
            for (id, kind_of, data, level) in &out.hook_calls {
                self.native_enchant_effect(id, kind_of, data, *level, victim_id);
            }
            if !out.hook_calls.is_empty()
                && let Some(epoch) = self.native_lifecycle.epoch()
                && let Ok(weapon) = crate::game::api_values::TryIntoApi::try_into_api(stack)
            {
                let attacker = mod_api::EntityRef::new(epoch, self.own_entity_id() as u32);
                let victim = mod_api::EntityRef::new(epoch, victim_id);
                for (id, kind_of, data, level) in out.hook_calls {
                    self.native_enchant_effect_v2(mod_api::__private::EnchantEffectV2Call {
                        enchantment: &id,
                        kind: &kind_of,
                        data: &data,
                        level,
                        attacker,
                        victim,
                        weapon: &weapon,
                    });
                }
            }
        }
        if bursts {
            let origin = self
                .mobs
                .get(mob)
                .map(|m| [m.position.x, m.position.y, m.position.z]);
            // A native effect may have moved the victim since the hit.
            let place = if place.origin == origin {
                place
            } else {
                self.hit_place(origin)
            };
            self.post_attack_bursts_from(
                stack,
                &kind,
                &place,
                attacker_kind.as_deref(),
                HitSource {
                    is_direct: Some(is_direct),
                    ..source
                },
            );
        }
    }
    /// `EnchantmentHelper.doPostAttackEffectsWithItemSource`'s attacker loop
    /// for a projectile's hit: the firing weapon's `minecraft:post_attack`
    /// effects with `enchanted: attacker` and `affected: victim` (a data
    /// pack's ignite or applied effect on a bow, say). The victim-worn loop
    /// is `mob_post_attack`'s; `affected: attacker` bursts are the melee
    /// `post_attack`'s. A projectile is not its owner's direct hit, so
    /// `is_direct` holds only when the direct entity is the owner itself.
    pub(super) fn projectile_weapon_post_attack(
        &mut self,
        owner: Option<Who>,
        weapon: &ItemStack,
        victim: Who,
        direct: &str,
        damage_type: &str,
    ) {
        // Arrows use the overload without a break consumer, so they have
        // no item loop without a living owner. A thrown trident supplies a
        // break consumer, and with no resolved owner it is its own causing
        // entity. The separate mob-victim trident loop already handles this.
        let ownerless_trident_player_hit =
            matches!(victim, Who::Player) && direct == "minecraft:trident";
        let attacker_kind = match owner {
            Some(Who::Player) => Some("minecraft:player".to_owned()),
            Some(Who::Mob(id)) => self
                .mobs
                .iter()
                .find(|m| m.id == id && !m.removed)
                .map(|m| m.kind.id.clone())
                .or_else(|| {
                    self.dragon
                        .as_ref()
                        .filter(|d| ownerless_trident_player_hit && d.id == id)
                        .map(|_| "minecraft:ender_dragon".to_owned())
                }),
            None => None,
        }
        .or_else(|| ownerless_trident_player_hit.then(|| direct.to_owned()));
        let Some(attacker_kind) = attacker_kind else {
            return;
        };
        let (victim_index, victim_kind) = match victim {
            Who::Mob(id) => match self.mob_index.find(&self.mobs, id) {
                Some(i) => (Some(i), Some(self.mobs[i].kind.id.clone())),
                None => (None, None),
            },
            Who::Player => (None, Some("minecraft:player".to_owned())),
        };
        let Some(victim_kind) = victim_kind else {
            return;
        };
        // `Enchantment.damageContext`: ORIGIN is the victim's position, as
        // the melee and mob loops supply it, so a `location_check` gate
        // evaluates where the victim stands.
        let origin = match victim_index {
            Some(i) => self
                .mobs
                .get(i)
                .map(|m| [m.position.x, m.position.y, m.position.z]),
            None => self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]),
        };
        let place = self.hit_place(origin);
        let ctx = EffectContext {
            place: Some(&place),
            this: Some(&victim_kind),
            attacker: Some(&attacker_kind),
            direct_attacker: Some(direct),
            is_direct: attacker_kind == direct,
            damage_type: Some(damage_type),
            items: Some(world_items!(self)),
            origin,
            ..Default::default()
        };
        let mut ignite = 0.0f32;
        let mut mob_effects = Vec::new();
        let mut hook_calls: Vec<(String, String, std::sync::Arc<horizon_core::nbt::Tag>, u32)> =
            Vec::new();
        for (id, level) in weapon.all_enchantments().iter() {
            let Some(def) = world_stations!(self).enchantments.get(id) else {
                continue;
            };
            for (effect_index, effect) in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if effect["enchanted"] != "attacker" || effect["affected"] != "victim" {
                    continue;
                }
                // An `all_of` holds its effects in order, under this entry's
                // requirements: flatten it (depth-first) before filtering,
                // so a wrapped ignite/apply_mob_effect still lands.
                let mut leaves: Vec<Value> = Vec::new();
                let mut pending = vec![effect["effect"].clone()];
                while let Some(e) = pending.pop() {
                    let is_all_of = e["type"].as_str().is_some_and(|t| {
                        t.trim_start_matches("minecraft:") == "all_of"
                            && (!t.contains(':') || t.starts_with("minecraft:"))
                    });
                    if is_all_of {
                        let mut children: Vec<Value> = e["effects"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .cloned()
                            .collect();
                        children.reverse();
                        pending.extend(children);
                    } else {
                        leaves.push(e);
                    }
                }
                // Only the kinds this loop applies, in order; an entry with
                // none (Channeling's summon/sound) draws no requirements.
                let mut supported: Vec<(Value, String, bool)> = Vec::new();
                for e in leaves {
                    let kind_of = match e["type"].as_str() {
                        Some(k) if k.contains(':') => k.to_owned(),
                        Some(k) => format!("minecraft:{k}"),
                        None => continue,
                    };
                    let own = !kind_of.starts_with("minecraft:");
                    if !own
                        && !matches!(&*kind_of, "minecraft:ignite" | "minecraft:apply_mob_effect")
                    {
                        continue;
                    }
                    supported.push((e, kind_of, own));
                }
                if supported.is_empty() {
                    continue;
                }
                // The entry's requirements, once, against the world's
                // enchantment tables (a world-only damage tag counts).
                let mut random = self.world.random.clone();
                let ok = effect.get("requirements").is_none_or(|r| {
                    world_stations!(self)
                        .enchantments
                        .condition(r, *level, &ctx, &mut random)
                });
                self.world.random = random;
                if !ok {
                    continue;
                }
                for (e, kind_of, own) in supported {
                    if own {
                        if let Some(data) = def.native_post_attack.get(&effect_index) {
                            hook_calls.push((id.to_string(), kind_of, data.clone(), *level));
                        }
                    } else if kind_of == "minecraft:ignite" {
                        ignite = ignite
                            .max(horizon_client::enchant::level_value(&e["duration"], *level));
                    } else {
                        mob_effects.push((e, *level));
                    }
                }
            }
        }
        if ignite > 0.0 {
            match (victim, victim_index) {
                (Who::Mob(_), Some(i)) => {
                    if !self.mobs[i].kind.flags.fire_immune {
                        self.mobs[i].ignite_for_ticks((ignite * 20.0) as i32);
                    }
                }
                (Who::Player, _) => {
                    if let Some(p) = self.player.as_mut()
                        && !self.creative
                    {
                        let _ = p.ignite_for_ticks((ignite * 20.0) as i32);
                    }
                }
                _ => {}
            }
        }
        for (effect, level) in &mob_effects {
            match (victim, victim_index) {
                (Who::Mob(_), Some(i)) => self.apply_mob_effect(i, effect, *level),
                (Who::Player, _) => self.apply_player_mob_effect(effect, *level),
                _ => {}
            }
        }
        if let Who::Mob(victim_id) = victim {
            for (eid, kind_of, data, level) in hook_calls {
                self.native_enchant_effect(&eid, &kind_of, &data, level, victim_id);
            }
        }
    }
    /// `ApplyMobEffect.apply` on the host player: one of `to_apply` picked
    /// and timed from the player's own random (`ApplyMobEffect` rolls on the
    /// affected entity), as `apply_mob_effect` does for a mob.
    fn apply_player_mob_effect(&mut self, effect: &Value, level: u32) {
        let ids: Vec<&str> = match &effect["to_apply"] {
            Value::String(id) => vec![id.as_str()],
            Value::Array(list) => list.iter().filter_map(|v| v.as_str()).collect(),
            _ => Vec::new(),
        };
        if ids.is_empty() || self.player.is_none() {
            return;
        }
        let pick = random_source::entity()
            .next_int_bound(ids.len() as i32)
            .unwrap_or(0) as usize;
        let between = |min: &str, max: &str| {
            let (lo, hi) = (
                level_value(&effect[min], level),
                level_value(&effect[max], level),
            );
            random_source::entity().next_float() * (hi - lo) + lo
        };
        let ticks = (between("min_duration", "max_duration") * 20.0).round() as i32;
        let amplifier = (between("min_amplifier", "max_amplifier").round() as i32).max(0);
        if let Some(id) = super::potions::mob_effect_id(ids[pick]) {
            let id = id.strip_prefix("minecraft:").unwrap_or(id);
            self.add_player_effect_by(
                horizon_client::effects::EffectInstance::new(id, ticks, amplifier),
                "unknown",
            );
        }
    }
    /// `AbstractArrow.hitBlockEnchantmentEffects`: the firing weapon's
    /// `minecraft:hit_block` effects where its projectile stuck in a block,
    /// at the hit location clamped into that block
    /// (`BlockPos.clampLocationWithin`, as `channel_rod_hit` clamps).
    /// Channeling's own lightning stays the trident path's hardcoded rod
    /// strike; its requirements (weather, a sky-seeing rod) are not ones
    /// `condition` reads, so this loop never fires it a second time.
    pub(super) fn hit_block_enchantment_effects(
        &mut self,
        weapon: &ItemStack,
        pos: BlockPos,
        location: Vec3,
        projectile: &str,
        owner: Option<Who>,
        guest: Option<u32>,
    ) {
        // The hit location clamped into its block
        // (`BlockPos.clampLocationWithin`), computed before requirements
        // are evaluated: vanilla's block-hit context names it as ORIGIN.
        let edge = f64::from(1.0e-5f32);
        let clamp =
            |v: f64, origin: i32| v.clamp(f64::from(origin) + edge, f64::from(origin) + 1.0 - edge);
        let at = [
            clamp(location.x, pos.x),
            clamp(location.y, pos.y),
            clamp(location.z, pos.z),
        ];
        // Vanilla's block-hit context supplies the projectile as `this`
        // and no attacker or direct-attacker at all.
        let place = self.hit_place(Some(at));
        let ctx = EffectContext {
            this: Some(projectile),
            items: Some(world_items!(self)),
            origin: Some(at),
            place: Some(&place),
            ..Default::default()
        };
        let mut run = Vec::new();
        for (id, level) in weapon.all_enchantments().iter() {
            let Some(def) = world_stations!(self).enchantments.get(id) else {
                continue;
            };
            for effect in def.effects["minecraft:hit_block"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let ok = effect.get("requirements").is_none_or(|r| {
                    world_stations!(self).enchantments.condition(
                        r,
                        *level,
                        &ctx,
                        &mut self.world.random,
                    )
                });
                if ok {
                    run.push((effect["effect"].clone(), *level));
                }
            }
        }
        // `SummonEntityEffect` names the summoning player as the bolt's
        // cause, as Channeling's strike does.
        let cause = (owner == Some(Who::Player)).then_some(guest);
        for (effect, level) in &run {
            self.apply_hit_block_effect(effect, *level, at, cause);
        }
    }
    /// One `minecraft:hit_block` effect at the block its projectile hit:
    /// `AllOf`, `PlaySoundEffect` and `SummonEntityEffect` of a lightning
    /// bolt (a data pack's own strike). The other effect kinds act on an
    /// affected entity, which a block hit has none of.
    fn apply_hit_block_effect(
        &mut self,
        effect: &Value,
        level: u32,
        at: [f64; 3],
        cause: Option<Option<u32>>,
    ) {
        match effect["type"]
            .as_str()
            .map(|t| t.trim_start_matches("minecraft:"))
        {
            Some("all_of") => {
                for e in effect["effects"].as_array().into_iter().flatten() {
                    self.apply_hit_block_effect(e, level, at, cause);
                }
            }
            Some("summon_entity") if effect["entity"] == "minecraft:lightning_bolt" => {
                self.spawn_bolt(at, false);
                if let Some(cause) = cause
                    && let Some(bolt) = self.bolts.last_mut()
                {
                    bolt.cause = Some(cause);
                }
            }
            Some("play_sound") => {
                // `PlaySoundEffect`: the sound for the level (a list picks
                // by level; an entry may be a `{sound_id, range}` event),
                // volume and pitch sampled as `FloatProvider`s (a number
                // is a constant provider, a missing field plays at 1.0).
                let Some(sound) = super::projectile_spawned::level_sound(effect, level) else {
                    return;
                };
                let volume = if effect["volume"].is_null() {
                    1.0
                } else {
                    match super::projectile_spawned::float_provider(&effect["volume"]) {
                        Some(provider) => provider.sample(&mut self.world.random),
                        None => return,
                    }
                };
                let pitch = if effect["pitch"].is_null() {
                    1.0
                } else {
                    match super::projectile_spawned::float_provider(&effect["pitch"]) {
                        Some(provider) => provider.sample(&mut self.world.random),
                        None => return,
                    }
                };
                self.audio.play(sound, Some(at), volume, pitch);
            }
            _ => {}
        }
    }

    pub(in crate::game) fn hit_place(&self, origin: Option<[f64; 3]>) -> LootPlace {
        let biome = origin.and_then(|p| self.loot_biome(p.map(|v| v.floor() as i32)));
        let mut level = self.loot_level(biome);
        level.thundering = self.thundering_now();
        LootPlace {
            origin,
            level: Some(level),
            ..Default::default()
        }
    }

    /// Dispatches custom `minecraft:post_attack` enchantment entries on
    /// `weapon` for a landed melee hit (`attacker` -> `victim`) judged against
    /// `damage_type`.
    pub(in crate::game) fn dispatch_weapon_post_attack(
        &mut self,
        weapon: &ItemStack,
        attacker_id: u32,
        attacker_kind: &str,
        victim_id: u32,
        victim_kind: &str,
        victim_origin: Option<[f64; 3]>,
        damage_type: &str,
        captured_motion: Option<(f64, bool)>,
    ) {
        if !world_stations!(self).enchantments.has_native_post_attack() {
            return;
        }
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return;
        };
        let levels = weapon.all_enchantments();
        if levels.is_empty() {
            return;
        }
        let place = self.hit_place(victim_origin);
        let direct_motion = captured_motion.or_else(|| {
            if attacker_kind == "minecraft:player" {
                self.player
                    .as_ref()
                    .map(|p| (p.fall_distance, p.fall_flying || p.flying))
            } else {
                self.mobs
                    .iter()
                    .find(|m| m.id == attacker_id)
                    .map(|m| (m.fall_distance, m.extra.fall_flying))
            }
        });
        let ctx = EffectContext {
            place: Some(&place),
            direct_motion,
            this: Some(victim_kind),
            attacker: Some(attacker_kind),
            direct_attacker: Some(attacker_kind),
            is_direct: true,
            damage_type: Some(damage_type),
            items: Some(world_items!(self)),
            origin: victim_origin,
            ..Default::default()
        };
        let mut random = self.world.random.clone();
        let out = weapon_post_attack(
            &world_stations!(self).enchantments,
            &levels,
            &ctx,
            &mut random,
            false,
        );
        self.world.random = random;
        if out.hook_calls.is_empty() {
            return;
        }
        let Ok(weapon) = crate::game::api_values::TryIntoApi::try_into_api(weapon) else {
            return;
        };
        let attacker = mod_api::EntityRef::new(epoch, attacker_id);
        let victim = mod_api::EntityRef::new(epoch, victim_id);
        for (id, kind_of, data, level) in out.hook_calls {
            self.native_enchant_effect_v2(mod_api::__private::EnchantEffectV2Call {
                enchantment: &id,
                kind: &kind_of,
                data: &data,
                level,
                attacker,
                victim,
                weapon: &weapon,
            });
        }
    }

    /// Capture the resolved weapon before retaliation can consume it.
    pub(super) fn mob_weapon_snapshot(&self, id: u32) -> Option<MobWeapon> {
        if !world_stations!(self).enchantments.has_native_post_attack() {
            return None;
        }
        let mob = self.mobs.iter().find(|mob| mob.id == id)?;
        let stack =
            horizon_client::mobs::finalize::item_stack(mob, horizon_items::equipment::MAINHAND)?;
        Some(MobWeapon {
            id,
            kind: canonical_entity_id(&mob.kind.id).into_owned(),
            stack,
            motion: (mob.fall_distance, mob.extra.fall_flying),
        })
    }

    pub(super) fn mob_weapon_post_attack_on_mob(
        &mut self,
        attacker: MobWeapon,
        victim_id: u32,
        damage_type: &str,
    ) {
        let Some((victim_kind, origin)) = self.mobs.iter().find(|m| m.id == victim_id).map(|m| {
            (
                canonical_entity_id(&m.kind.id).into_owned(),
                Some([m.position.x, m.position.y, m.position.z]),
            )
        }) else {
            return;
        };
        self.dispatch_weapon_post_attack(
            &attacker.stack,
            attacker.id,
            &attacker.kind,
            victim_id,
            &victim_kind,
            origin,
            damage_type,
            Some(attacker.motion),
        );
    }

    pub(super) fn mob_weapon_post_attack_on_player(
        &mut self,
        attacker: MobWeapon,
        damage_type: &str,
    ) {
        let victim_id = self.own_entity_id() as u32;
        let origin = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        self.dispatch_weapon_post_attack(
            &attacker.stack,
            attacker.id,
            &attacker.kind,
            victim_id,
            "minecraft:player",
            origin,
            damage_type,
            Some(attacker.motion),
        );
    }
    /// `EnchantmentHelper.doPostPiercingAttackEffects`: the
    /// `minecraft:post_piercing_attack` effects of the weapon in hand after a
    /// jab (Lunge's dash).
    pub(super) fn post_piercing_attack(&mut self) {
        let Some(held) = self.held().cloned() else {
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
        // Lunge's requirements: not riding, gliding or in water, and a
        // player outside creative with at least 7 food.
        let Some(p) = self.player.as_ref() else {
            return;
        };
        if effects.is_empty()
            || self.riding.is_some()
            || p.fall_flying
            || p.fluids.was_touching_water
            || !(self.creative || p.health.food.food >= 7)
        {
            return;
        }
        for (level, effect) in effects {
            self.apply_piercing_effect(&effect, level);
        }
    }
    /// One `post_piercing_attack` effect on the player: `AllOf`,
    /// `ChangeItemDamage`, `ApplyExhaustion`, `ApplyEntityImpulse` and
    /// `PlaySoundEffect`.
    fn apply_piercing_effect(&mut self, effect: &serde_json::Value, level: u32) {
        let amount = || level_value(&effect["amount"], level);
        match effect["type"].as_str() {
            Some("minecraft:all_of") => {
                for e in effect["effects"].as_array().into_iter().flatten() {
                    self.apply_piercing_effect(e, level);
                }
            }
            Some("minecraft:change_item_damage") => self.damage_held(amount() as u32),
            Some("minecraft:apply_exhaustion") => {
                if let Some(p) = self.player.as_mut() {
                    p.cause_food_exhaustion(amount());
                }
            }
            // The direction turned by the look (`Entity.getLookQuaternion`:
            // pitch about x, then yaw about y), scaled by coordinate_scale
            // and the magnitude, added to the velocity (the guest's client
            // is told of it by `guest_hit_by`).
            Some("minecraft:apply_impulse") => {
                let impulse = look_impulse(effect, level, self.yaw, self.pitch);
                if let Some(p) = self.player.as_mut() {
                    p.velocity = p.velocity.add_vector(impulse);
                }
            }
            // The sound for the level (a list picks by level), heard by all.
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
                    let at = self
                        .player
                        .as_ref()
                        .map(|p| [p.position.x, p.position.y, p.position.z]);
                    self.audio.play(sound, at, float("volume"), float("pitch"));
                }
            }
            _ => {}
        }
    }
    /// `ApplyMobEffect.apply`: one of `to_apply` (a single id or a list) for a
    /// random duration and amplifier between the level-based bounds.
    fn apply_mob_effect(&mut self, mob: usize, effect: &serde_json::Value, level: u32) {
        let Some(m) = self.mobs.get_mut(mob) else {
            return;
        };
        let ids: Vec<&str> = match &effect["to_apply"] {
            serde_json::Value::String(id) => vec![id.as_str()],
            serde_json::Value::Array(list) => list.iter().filter_map(|v| v.as_str()).collect(),
            _ => Vec::new(),
        };
        if ids.is_empty() {
            return;
        }
        // HolderSet.getRandomElement, then Mth.randomBetween for both values.
        let pick = m.random.next_int_bound(ids.len() as i32).unwrap_or(0) as usize;
        let mut between = |min: &str, max: &str| {
            let (lo, hi) = (
                level_value(&effect[min], level),
                level_value(&effect[max], level),
            );
            m.random.next_float() * (hi - lo) + lo
        };
        let ticks = (between("min_duration", "max_duration") * 20.0).round() as i32;
        let amplifier = (between("min_amplifier", "max_amplifier").round() as i32).max(0);
        if let Some(id) = super::potions::mob_effect_id(ids[pick]) {
            let (new, entity) = (!m.has_effect(id), m.id as i32);
            m.add_effect(id, ticks, amplifier);
            self.mod_effect_added(id, Some(entity), amplifier, new);
            self.effect_added_detail(id, Some(entity), amplifier, ticks, new, "unknown");
        }
    }
}
