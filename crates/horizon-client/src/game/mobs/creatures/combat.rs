// Included in creatures/mod.rs to preserve its existing module scope.
// Mob-vs-mob and mob-vs-player combat, armor wear, effects, elder curse, and grief rules.

impl Game<'_> {
    /// `Mob.burnUndead` for a mob in daylight with an item on its sun
    /// protection slot (the head, or the body for a zombie horse or
    /// nautilus): `hurtAndBreak(random.nextInt(2))` on a damageable item, and
    /// when it breaks the slot empties and `onEquippedItemBroken` broadcasts
    /// the break event.
    pub(super) fn wear_sun_protection(&mut self, id: u32) {
        use horizon_core::equipment_slot::EquipmentSlot;
        let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
            return;
        };
        let slot = m.sun_protection_slot();
        let body = slot == EquipmentSlot::Body;
        let Some(stack) = m.item_by_slot(slot) else {
            return;
        };
        if !horizon_client::stations::is_damageable(self.res.items(), &stack) {
            return;
        }
        let at = [m.position.x, m.position.y, m.position.z];
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        let amount = m.random.next_int_bound(2).unwrap_or(0) as u32;
        if amount == 0 {
            return;
        }
        let (updated, broken) = self.damage_living_stack(&stack, amount, id);
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if m.item_by_slot(slot).as_ref() != Some(&stack) {
            return;
        }
        m.set_equipment_stack(slot as usize, updated);
        if broken.is_some() {
            // LivingEntity.entityEventForEquipmentBreak: head 49, body 65.
            self.lan_entity_event(id as i32, if body { 65 } else { 49 }, at);
        }
    }
    /// `LivingEntity.updateFallFlying`'s wear, `ItemStack.hurtAndBreak(1, this,
    /// slot)` on the glider `MobEvent::GliderWear` picked: Unbreaking (from the
    /// level's random, `Enchantment.modifyItemFilteredCount`) may save it, and
    /// the rest goes on the stack where it is worn. Only a part's `break_now`
    /// breaks one (`canGlideUsing` picks none a point would break): emptied, with its event.
    pub(in crate::game) fn wear_mob_glider(
        &mut self,
        id: u32,
        slot: horizon_core::equipment_slot::EquipmentSlot,
    ) {
        let Some(stack) = self
            .mobs
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| horizon_client::mobs::finalize::equipment_stack(m, slot))
        else {
            return;
        };
        if !horizon_client::stations::is_damageable(self.res.items(), &stack) {
            return;
        }
        let (updated, broken) = self.damage_living_stack(&stack, 1, id);
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        let at = [m.position.x, m.position.y, m.position.z];
        m.set_equipment_stack(slot as usize, updated);
        if broken.is_some() {
            let event = horizon_client::mobs::item_break::equipment_break_event(slot);
            self.lan_entity_event(id as i32, event, at);
        }
    }
    /// `LivingEntity.hurtArmor` -> `LivingEntity.doHurtEquipment`, from the hit
    /// `MobEvent::ArmorHurt` reported. `Horse` and `Wolf` override `hurtArmor`,
    /// and both ask for the BODY slot alone, so the body piece is the only one
    /// this wears: it loses `max(1, damage / 4)` durability,
    /// Unbreaking applied, and at its maximum the slot empties and the break
    /// event goes out (`LivingEntity.entityEventForEquipmentBreak`: 65 for the
    /// body — 49 to 52 are the four armour slots, which only a player's own
    /// pieces reach). A fire hit leaves a fire-resistant piece alone
    /// (`ItemStack.canBeHurtBy`). A wolf's wolf armour wears inside the hit
    /// (`wolf::wear_body`) instead, so that a hit the same tick breaks it cannot
    /// absorb the next one.
    pub(super) fn hurt_mob_armor(&mut self, id: u32, damage: f32, source: &HurtSource<'_>) {
        use horizon_core::equipment_slot::EquipmentSlot;
        if damage <= 0.0 {
            return;
        }
        let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
            return;
        };
        let at = [m.position.x, m.position.y, m.position.z];
        let amount = ((damage / 4.0) as u32).max(1);
        let name = source.damage_type;
        // A piece's maximum, or none when it may not lose durability at all.
        // `doHurtEquipment` starts from the item's `equippable` component
        // (`Equippable equippable = item.get(DataComponents.EQUIPPABLE)`), so a
        // damageable item with no such component — a sword put in a horse's body
        // slot by `/item replace` — never wears; `equip_damage_on_hurt` alone
        // cannot say that, since it defaults to true when the component is absent.
        fn wearable(me: &Game<'_>, stack: &ItemStack, name: &str) -> Option<u32> {
            let info = me.res.items().get(&stack.item)?;
            if info.equip_slot.is_none()
                || !horizon_client::item_sync::damage_on_hurt(stack, info.equip_damage_on_hurt)
                || info.max_damage == 0
                || !horizon_client::stations::is_damageable(me.res.items(), stack)
                || !me.stack_can_be_hurt_by(stack, name).unwrap_or(true)
            {
                return None;
            }
            Some(info.max_damage)
        }
        let Some(body) = self
            .mobs
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| m.item_by_slot(EquipmentSlot::Body))
        else {
            return;
        };
        if wearable(self, &body, name).is_none() {
            return;
        }
        // ArmorHurtEvent for a mob's body armor.
        let mut amount = amount;
        if mod_api::__private::listened(mod_api::HookId::ArmorHurt)
            && let Ok(body_snapshot) = body.try_into_api()
        {
            let kind = self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map(super::native_hooks::mob_kind)
                .unwrap_or_default();
            let mut entries = vec![mod_api::ArmorHurt {
                slot: EquipmentSlot::Body,
                stack: body_snapshot,
                damage: super::durability_damage(damage),
                new_damage: super::durability_damage(damage),
            }];
            let mut cancel = false;
            self.native_armor_hurt(None, id, &kind, source, &mut entries, &mut cancel);
            if cancel {
                return;
            }
            amount = super::answered_wear(&entries, EquipmentSlot::Body, amount);
            if amount == 0 {
                return;
            }
            // A mod may have swapped the piece: it is not worn by this hit.
            if self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .and_then(|m| m.item_by_slot(EquipmentSlot::Body))
                != Some(body.clone())
            {
                return;
            }
        }
        let (updated, broken) = self.damage_living_stack(&body, amount, id);
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if m.item_by_slot(EquipmentSlot::Body).as_ref() != Some(&body) {
            return;
        }
        m.set_equipment_stack(EquipmentSlot::Body as usize, updated);
        if broken.is_some() {
            // LivingEntity.onEquippedItemBroken through the level's broadcast.
            let event =
                horizon_client::mobs::item_break::equipment_break_event(EquipmentSlot::Body);
            self.lan_entity_event(id as i32, event, at);
        }
    }
    /// Melee or ranged damage to another mob; whether the hit landed.
    pub(in crate::game) fn mob_hits_mob(
        &mut self,
        target: u32,
        amount: f32,
        mut source: Damage,
    ) -> bool {
        // A named kind read where no catalog was at hand (a mob spear's
        // `damage_type` component) carries no tags: take the catalog's. An
        // unregistered bare id is dropped by vanilla, so the stab falls
        // back to the spear's own damage source.
        if let horizon_client::mobs::DamageKind::Named(named) = source.kind {
            match horizon_client::mobs::NamedDamage::registered(
                &self.health_resources.damage,
                named.name,
            ) {
                Some(registered) => {
                    source.kind = horizon_client::mobs::DamageKind::Named(registered);
                }
                None if named.tags == 0 => {
                    source.kind = horizon_client::mobs::DamageKind::Spear;
                }
                None => {}
            }
        }
        if source.attacker_species.is_none()
            && let Some(Who::Mob(id)) = source.attacker
        {
            source.attacker_species = self.mobs.iter().find(|m| m.id == id).map(|m| m.species());
        }
        let mut killed = false;
        let mut hurt = false;
        let mut infested = Vec::new();
        let catch_up = self.catch_up_countdowns(source.attacker, target);
        let aim = self.attacker_aim(source.attacker);
        // So `living_knockback` sees who hit and what they hold.
        let attack = self.attack_of_who(source.attacker);
        if let Some(target_idx) = self.mobs.iter().position(|m| m.id == target) {
            let causing_mob_idx = match source.attacker {
                Some(Who::Mob(id)) if id != target => {
                    self.mobs.iter().position(|m| m.id == id && !m.removed)
                }
                _ => None,
            };
            let previous_invulnerable = self.mobs[target_idx].invulnerable;
            let hit = {
                let player_causer = matches!(source.attacker, Some(Who::Player))
                    .then(|| crate::game::entity::acting_player_body_of!(self))
                    .flatten();
                let level = horizon_client::health::DamageLevel::of(
                    &mut self.world,
                    &self.pack.assets.registry,
                    Some(world_items!(self)),
                    Some(&self.pack.block_registries),
                    &self.damage_hooks,
                )
                .with_attributes(&self.motion.attributes)
                .with_epoch(self.native_lifecycle.epoch())
                .with_entity_attachments(&self.entity_attachments)
                .attacked_by(&attack);
                if let Some(att_idx) = causing_mob_idx
                    && let Ok([t, att]) = self.mobs.get_disjoint_mut([target_idx, att_idx])
                {
                    t.damage_aimed(
                        &mut level.with_causing(Some(horizon_client::health::LivingBody::Mob(att))),
                        amount,
                        source,
                        aim,
                    )
                } else {
                    self.mobs[target_idx].damage_aimed(
                        &mut level.with_causing(player_causer),
                        amount,
                        source,
                        aim,
                    )
                }
            };
            let t = &mut self.mobs[target_idx];
            hurt = hit;
            if hit && catch_up && t.invulnerable > previous_invulnerable {
                t.hurt_time = (t.hurt_time - 1).max(0);
                t.invulnerable = (t.invulnerable - 1).max(0);
            }
            if hit {
                killed = !t.alive();
                // The hurt or death sound the mob raised.
                for event in std::mem::take(&mut t.outbox) {
                    match event {
                        // Entity.playSound: where the event recorded it (the feet).
                        MobEvent::Sound(s, at, volume, pitch) => {
                            self.audio.play(&full_id(s), Some(at), volume, pitch);
                        }
                        MobEvent::SourcedSound(s, sound_source, at, volume, pitch) => {
                            self.audio.play_on(
                                sound_source.index(),
                                &full_id(s),
                                Some(at),
                                volume,
                                pitch,
                            );
                        }
                        MobEvent::Infested { at, velocities } => infested.push((at, velocities)),
                        other => {
                            // Left for the end of the tick.
                            t.outbox.push(other);
                        }
                    }
                }
            }
        }
        self.settle_creaking_hurt(target);
        if hurt {
            self.resolve_player_responsible(target, source);
        }
        for (at, velocities) in infested {
            self.spawn_infested(at, velocities);
        }
        // Axolotl.playAttackSound: playSound(AXOLOTL_ATTACK), once the bite hurt.
        if hurt
            && let Some(Who::Mob(attacker)) = source.attacker
            && let Some(m) = self
                .mobs
                .iter()
                .find(|m| m.id == attacker && m.species() == Species::Axolotl && !m.silent)
        {
            self.audio.play(
                "minecraft:entity.axolotl.attack",
                Some([m.position.x, m.position.y, m.position.z]),
                1.0,
                1.0,
            );
        }
        if killed && let Some(Who::Mob(killer)) = source.attacker {
            self.zombie_killed(killer, target);
        }
        hurt
    }
    /// `ServerPlayer.tellNeutralMobsThatIDied`: the mobs within 32 blocks
    /// across and 10 up and down get `NeutralMob.playerDied`, when the
    /// `forgive_dead_players` rule is on. A mob's `Who::Player` is the guest
    /// it is bound to in `bindings` (game/network/lan_mobs.rs), else the host's
    /// player, so only the mobs whose binding is `conn` (`None` for the
    /// host's player) hear it.
    pub(in crate::game) fn tell_neutral_mobs_player_died(
        &mut self,
        feet: [f64; 3],
        conn: Option<u32>,
    ) {
        // A client of someone else's world has the server's mobs only to show.
        if self.remote.is_some()
            || !self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::FORGIVE_DEAD_PLAYERS)
        {
            return;
        }
        let block = feet.map(f64::floor);
        let area = Aabb::new(
            Vec3::new(block[0], block[1], block[2]),
            Vec3::new(block[0] + 1.0, block[1] + 1.0, block[2] + 1.0),
        )
        .inflate(Vec3::new(32.0, 10.0, 32.0));
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let ids: Vec<u32> = self
            .mobs
            .iter()
            .filter(|m| {
                host.mob_players.get(&m.id).copied() == conn
                    && m.bounds().intersects(area)
                    && horizon_client::mobs::ai::forgives_dead_player(m)
            })
            .map(|m| m.id)
            .collect();
        for id in ids {
            let Some(epoch) = self.native_lifecycle.epoch() else {
                if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
                    horizon_client::mobs::ai::forgive_dead_player(mob);
                }
                continue;
            };
            let mob_ref = mod_api::MobRef::new(mod_api::EntityRef::new(epoch, id));
            let change = self
                .native_mob_target_event(mob_ref, None, false)
                .and_then(|target| self.native_mob_bind_target(id, target))
                .map_or(
                    horizon_client::mobs::TargetChange::Keep,
                    horizon_client::mobs::TargetChange::Set,
                );
            if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
                horizon_client::mobs::ai::forgive_dead_player_with_change(mob, change);
            }
        }
    }
    /// `MobEffectUtil.addEffectToPlayersAround` for an elder guardian:
    /// mining fatigue III for five minutes unless a stronger or longer one
    /// is on, with the curse sound and the elder's apparition.
    pub(super) fn elder_curse(&mut self, mob: u32, at: [f64; 3], silent: bool) {
        let mut cursed = Vec::new();
        self.for_each_player(|g| {
            if g.elder_curse_player(mob, at, silent) {
                cursed.push(g.lan_acting);
            }
        });
        // A guest's client shows the apparition and plays the curse itself
        // (ClientboundGameEventPacket.GUARDIAN_ELDER_EFFECT), the sound only
        // for 1: `isSilent() ? 0.0F : 1.0F`.
        if let Some(host) = self.lan.as_ref() {
            for conn in cursed.into_iter().flatten() {
                host.hub.send_to(
                    conn,
                    &horizon_protocol::packets::play::Clientbound::GameEvent(
                        horizon_protocol::packets::play::GameEvent {
                            event: horizon_client::lan::hub::game_event::GUARDIAN_ELDER_EFFECT,
                            param: crate::mobs::guardian::elder_curse_param(silent),
                        },
                    ),
                );
            }
        }
    }
    /// The curse on the player in place; whether it took.
    /// `MobEffectUtil.addEffectToPlayersAround` curses players whose game
    /// mode `isSurvival()` — survival or adventure — and never one allied
    /// to the source (`!source.isAlliedTo(player)`).
    pub(super) fn elder_curse_player(&mut self, mob: u32, at: [f64; 3], silent: bool) -> bool {
        use horizon_client::command::args::GameMode;
        if !matches!(self.mode, GameMode::Survival | GameMode::Adventure) {
            return false;
        }
        if horizon_client::scoreboard::teams_allied(self.mob_team(mob), self.player_team()) {
            return false;
        }
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        let d = p.position.subtract(Vec3::new(at[0], at[1], at[2]));
        if d.x * d.x + d.y * d.y + d.z * d.z >= 2500.0 || p.health.dead_or_dying() {
            return false;
        }
        // The player's effects are kept by their bare name. A curse as strong
        // that won't end within the next minute stays (endsWithin(1199)).
        let active = self.potions.effects.get("mining_fatigue");
        if active.is_some_and(|e| e.amplifier >= 2 && !e.ends_within(1199)) {
            return false;
        }
        let at = [p.position.x, p.position.y, p.position.z];
        self.give_player_effect("minecraft:mining_fatigue", 6000, 2);
        if self.lan_acting.is_none() {
            // ClientPacketListener.handleGameEvent: the apparition always, the
            // curse sound unless the elder is silent.
            if crate::mobs::guardian::elder_curse_param(silent) == 1.0 {
                self.audio
                    .play("minecraft:entity.elder_guardian.curse", Some(at), 1.0, 1.0);
            }
            self.particles.elder_guardian();
        }
        true
    }
    /// `hurtServer` on the player. `from` is the source's position (none: no
    /// direction), `known`: the causing mob when it is given (`/damage`),
    /// else the melee attacker is the mob nearest to `from`.
    /// `DamageSource.getEntity` as `entity_hurt_player` sees it when the hit's captured
    /// attacker is a player: a guest, the player in place, or one a guest's turn displaced.
    pub(super) fn attacking_player_view(
        &self,
        id: i32,
    ) -> Option<horizon_client::advancements::EntityView> {
        let id = u32::try_from(id).ok().filter(|&id| id != 0)?;
        self.guest_entity_view(id, "minecraft:entity_hurt_player")
            .or_else(|| {
                let player = self
                    .lan_outer_players
                    .iter()
                    .filter_map(|outer| outer.player.as_ref())
                    .find(|p| p.entity_id as u32 == id)?;
                Some(horizon_client::advancements::EntityView {
                    kind: "minecraft:player".into(),
                    position: [player.position.x, player.position.y, player.position.z],
                    ..Default::default()
                })
            })
    }
    pub(in crate::game) fn hurt_player_from(
        &mut self,
        amount: f32,
        from: Option<[f64; 3]>,
        damage_type: &str,
        known: Option<Option<u32>>,
        by_creative_player: bool,
    ) -> bool {
        let post_attack_if_alive = std::mem::take(&mut self.combat.post_attack_if_alive);
        let post_attack = std::mem::take(&mut self.combat.post_attack) || post_attack_if_alive;
        let rocket = std::mem::take(&mut self.combat.rocket_hit);
        let pierce = std::mem::take(&mut self.combat.piercing_hit);
        let melee = self.combat.melee_mob.take();
        // `Player.hurtServer`'s abilities or `ServerPlayer.canHarmPlayer` refuse the hit, both only
        // after `isInvulnerableTo` was asked: the hit runs up to there.
        let refused = self.abilities_refuse_hit(damage_type) || self.combat.refuse_player_hit;
        // A projectile entity dealt it: `#is_projectile`, or a firework
        // rocket (its `fireworks` type is not in the tag).
        let projectile = rocket
            || world_stations!(self)
                .enchantments
                .damage_tags
                .get("minecraft:is_projectile")
                .is_some_and(|t| t.contains(damage_type));
        let blocking = self.player_blocking(from, damage_type, pierce);
        let raised = blocking.is_some();
        // Melee: the attacker stands at `from` (another player's hit has no mob behind it).
        let attacker = match known {
            Some(known) => known,
            None if melee.is_some() => melee,
            // A source that names its projectile is caused by that projectile's owner: llama
            // spit is not `#is_projectile`, and the nearest mob need not be the llama.
            None if !projectile
                && horizon_client::health::names_its_projectile(damage_type)
                && self.combat.attack().projectile_entity.is_some() =>
            {
                self.combat.projectile_owner
            }
            None => from
                .filter(|_| !projectile && damage_type != "minecraft:player_attack")
                .and_then(|from| {
                    self.mobs
                        .iter()
                        .filter(|m| m.alive())
                        .min_by(|a, b| {
                            let d = |m: &horizon_client::mobs::Mob| {
                                (m.position.x - from[0]).powi(2) + (m.position.z - from[2]).powi(2)
                            };
                            d(a).total_cmp(&d(b))
                        })
                        .map(|m| m.id)
                }),
        };
        // The causing entity for the death message.
        let owner = self.combat.projectile_owner.take();
        // The mob that caused the hit, else the attack the caller landed it in (a projectile's
        // owner, another player's blow): `combat.attack`, read through `current_attack`.
        let mut attack = match attacker.or(owner) {
            Some(id) => self.attack_of(id as i32),
            None => self.current_attack(),
        };
        attack.projectile = self.combat.attack().projectile;
        attack.projectile_entity = self.combat.attack().projectile_entity;
        attack.direct_nbt = self.combat.attack().direct_nbt.clone();
        attack.direct = self.combat.attack().direct;
        attack.position = from;
        attack.projectile_weapon = self.combat.attack().projectile_weapon.clone();
        if let Some(a) = attacker.or(owner) {
            self.note_attacker(damage_type, a);
        }
        if let Some((id, name)) = self.combat.projectile_attacker.take() {
            self.note_named_attacker(damage_type, id, name);
        }
        // The projectile is the direct entity: named when it has no owner.
        if let Some(name) = self.combat.projectile_direct.take() {
            self.note_direct_entity(damage_type, name);
        }
        // DamageSource.scalesWithDifficulty: a mob (or its projectile's
        // owner) caused the hit, not a player.
        let living_cause = attacker.or(owner).is_some();
        // The native damage hook's causing entity: the one given, or the
        // owner of the projectile that hit (`projectile_owner` outlives a
        // projectile's other hits), not the guessed melee attacker. A caller that knows no mob
        // did it leaves the attack it landed the hit in: a player's, or none.
        let owner = owner.filter(|_| projectile);
        let causing = match known {
            Some(Some(id)) => id as i32,
            Some(None) => self.combat.attack().attacker,
            None => attacker.or(owner).map_or(attack.attacker, |id| id as i32),
        };
        let mut outcome = horizon_client::health::BlockOutcome::default();
        // The hit's own push, held back until after the shield's (`hurtServer`
        // runs `applyItemBlocking` before `dealDefaultKnockback`).
        let mut default_push: Option<([f64; 2], HurtSource<'_>)> = None;
        let events_before = self.player.as_ref().map_or(0, |p| p.events.len());
        let source_id = self.health_resources.damage.id(damage_type);
        let damage_outcome = if let Some(id) = source_id {
            let weapon = self.player_armor_weapon(attacker, projectile);
            self.hurt_player_equipment(
                id,
                amount,
                blocking,
                living_cause,
                causing,
                by_creative_player,
                &attack,
                weapon,
            )
        } else {
            Ok(Default::default())
        };
        // record_combat consumes the attacker on RecordedDamage or, for a
        // fully absorbed or blocked hit, the criterion alone. A hit ignored
        // during cooldown emits neither.
        let recorded = self
            .player
            .as_ref()
            .is_some_and(|p| super::combat::hit_recorded(p.events.get(events_before..), source_id));
        self.combat.finish_hit(damage_type, !refused && recorded);
        if let Ok(o) = damage_outcome
            && let Some(player) = self.player.as_mut()
            && {
                outcome = o;
                o.hurt
            }
        {
            // LivingEntity.hurtServer's dealDefaultKnockback: not inside the
            // hurt cooldown (a stronger hit there only adds its difference).
            if o.knockback {
                // No source position: a random direction.
                let (xd, zd) = from.map_or((0.0, 0.0), |from| {
                    (from[0] - player.position.x, from[2] - player.position.z)
                });
                // dealDefaultKnockback's `indicateDamage`, unless blocked.
                if o.blocked <= 0.0 {
                    player.health.indicate_damage(xd, zd, player.yaw);
                }
                let source = HurtSource {
                    damage_type,
                    causing,
                    direct: attack.projectile_direct(damage_type),
                    position: None,
                };
                default_push = Some(([xd, zd], source));
            }
            // The thorns hurt the entity that caused the hit, if there is one,
            // and only when the hit is an attack's: `doPostAttackEffects` runs
            // from the attacks, not `hurtServer` (a sonic boom, `/damage`, a
            // roar or Thorns' own hit answer nothing).
            let killed = self.player.as_ref().is_some_and(|p| {
                super::wither::killed(true, p.health.dead_or_dying(), p.health.totem_used)
            });
            if let Some(a) = attacker.or(owner)
                && post_attack
                && !(post_attack_if_alive && killed)
            {
                self.thorns(a);
            }
        }
        // LivingEntity.playSecondaryHurtSound: a thorns hit that landed whole
        // sounds where the player stands, for everyone around.
        if let Some(p) = self.player.as_ref()
            && p.events.get(events_before..).is_some_and(|new| {
                new.iter().any(|e| {
                    matches!(
                        e,
                        horizon_client::motion::MotionEvent::Health(HealthEvent::Phase(
                            "thorns-sound"
                        ))
                    )
                })
            })
        {
            let at = [p.position.x, p.position.y, p.position.z];
            self.audio
                .play("minecraft:enchant.thorns.hit", Some(at), 1.0, 1.0);
        }
        // LivingEntity.hurtServer: ENTITY_HURT_PLAYER, unless it returned
        // early (invulnerable, or inside the hurt cooldown).
        // A hit a native mod canceled records no damage (hurtServer never ran).
        // The view is stashed for `record_combat` to fire when the hurt's
        // Criterion event drains: environmental hurts fire from there too,
        // and no hurt fires twice.
        if outcome.hurt || outcome.sound {
            let source = attacker
                .or(owner)
                .and_then(|id| self.mob_index.get(&self.mobs, id))
                .map(|m| self.mob_entity(m))
                .or_else(|| self.attacking_player_view(causing));
            // `DamageSourcePredicate.matches` tests `getDirectEntity`: the
            // projectile itself, whoever shot it.
            let struck_by = attack.direct_projectile(damage_type);
            // `/damage ... by` a projectile alone makes it the causing entity too.
            // `AbstractArrow.onHitEntity`: so is an arrow or a trident whose owner is
            // none or gone (`getOwner() != null ? owner : this`).
            let ownerless = source.is_none() && (attacker.or(owner).is_some() || causing == 0);
            let own_cause = struck_by.is_some()
                && (attack.projectile == Some(causing)
                    || (attack.projectile_is_arrow && attack.direct.is_none() && ownerless));
            let source = source.or_else(|| struck_by.clone().filter(|_| own_cause));
            self.combat.criterion_views.push((
                horizon_client::advancements::DamageView {
                    kind: damage_type.to_owned(),
                    is_direct: own_cause || (!projectile && struck_by.is_none()),
                    direct: struck_by.or_else(|| source.clone().filter(|_| !projectile)),
                    source,
                    original: amount,
                    actual: outcome.dealt,
                    blocked: outcome.blocked > 0.0,
                },
                // The player's effects at the hurt, before any the hit
                // applies afterwards (a shulker bullet's levitation): the
                // trigger reads these, not the drain-time effects.
                self.player_effect_views(),
            ));
        }
        if raised {
            let source = HurtSource {
                damage_type,
                causing,
                direct: attack.projectile_direct(damage_type),
                position: None,
            };
            self.after_block(outcome, (attacker, projectile), source, &attack);
        }
        // `LivingEntity.dealDefaultKnockback`: after the item's block push, so
        // a half-blocked hit pushes the defender back the way vanilla does.
        if let Some(([xd, zd], source)) = default_push {
            self.knock_back_player(f64::from(0.4_f32), xd, zd, source, &attack, amount);
            if let Some(p) = self.player.as_mut()
                && let Some(r) = p.hurt_log.last_mut()
            {
                r.knockback = Some([p.velocity.x, p.velocity.y, p.velocity.z]);
            }
        }
        outcome.hurt
    }
    /// A status effect from a mob, arrow or splash potion (`addEffect`).
    pub(in crate::game) fn give_player_effect(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    ) {
        self.give_mob_effect(effect, ticks, amplifier, false);
    }
    /// An `entity_inside` part's `EntityWrite::AddEffect` for the player:
    /// `LivingEntity.addEffect` (a mod block's `entityInside` calls
    /// `entity.addEffect` itself), through `add_player_effect_by`, so the
    /// `mob_effect_applicable` hook, the effect's status, sound and absorption
    /// and the added-effect hooks run as for any other add. Unlike
    /// [`Self::give_player_effect`], creative players get it too (a spectator
    /// never reaches here: `isAffectedByBlocks`); only the wither rose's own
    /// contact skips them.
    pub(in crate::game) fn give_inside_effect(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    ) {
        if let Some(instance) = mob_effect_instance(effect, ticks, amplifier, false, false) {
            // Paper's `EntityPotionEffectEvent.Cause.UNKNOWN`: a mod block has no
            // cause of its own.
            self.add_player_effect_by(instance, "unknown");
        }
    }
    /// A mob's effect on the player. Creative and spectator players shrug off
    /// the damaging effects here, but the nautilus's ambient Breath is plain
    /// `addEffect` and lands in every game mode.
    pub(super) fn give_mob_effect(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
        ambient: bool,
    ) {
        let immune = self.creative || self.spectator();
        if let Some(instance) = mob_effect_instance(effect, ticks, amplifier, ambient, immune) {
            self.potions.effects.add(instance);
        }
    }
    /// `WitherRoseBlock.entityInside` for the player: on a server level that
    /// isn't peaceful, `getBeeInteractionEffect` (Wither, 40 ticks) unless the
    /// player is invulnerable to wither damage (creative, spectator). A
    /// server's player gets it from the server.
    pub(in crate::game) fn wither_rose_contact(&mut self) {
        if self.remote.is_some() || self.ui.difficulty == 0 {
            return;
        }
        self.give_player_effect("minecraft:wither", 40, 0);
    }
    pub(in crate::game) fn hurt_player_by(&mut self, damage_type: &str, amount: f32) {
        self.hurt_player_caused_by(damage_type, amount, None);
    }
    /// [`Self::hurt_player_by`] with the living non-player that caused the damage
    /// (`DamageSource.getEntity`), when there is one: the difficulty then scales it
    /// (`DamageSource.scalesWithDifficulty`).
    pub(in crate::game) fn hurt_player_caused_by(
        &mut self,
        damage_type: &str,
        amount: f32,
        cause: Option<u32>,
    ) {
        let attack = self.current_attack();
        let events_before = self.player.as_ref().map_or(0, |p| p.events.len());
        let source = self.health_resources.damage.id(damage_type);
        if self.player.is_some()
            && let Some(id) = source
        {
            let causing = cause.map_or(0, |id| id as i32);
            let _ = self.hurt_player_equipment(
                id,
                amount,
                None,
                cause.is_some(),
                causing,
                false,
                &attack,
                None,
            );
        }
        let recorded = self
            .player
            .as_ref()
            .is_some_and(|p| super::combat::hit_recorded(p.events.get(events_before..), source));
        self.combat.finish_hit(damage_type, recorded);
    }
    /// `EventHooks.canEntityGrief(level, entity)`: the `mob_griefing` rule,
    /// which a mod may change for `entity` (`EntityMobGriefingEvent`). No
    /// entity: the rule alone, as NeoForge.
    pub(in crate::game) fn can_entity_grief(&self, entity: Option<u32>) -> bool {
        let rule = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING);
        entity.map_or(rule, |entity| self.entity_grief(entity, rule))
    }
    /// Whether a large fireball's blast lights fire (`LargeFireball.onHit`):
    /// [`Self::can_entity_grief`] for its owner, as `getOwner()` gives it. That
    /// is the mob that shot it, or the player who owns it (the guest on `guest`,
    /// else the player in place). An owner that is gone, or none, reads the rule.
    pub(in crate::game) fn large_fireball_fire(
        &self,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> bool {
        self.can_entity_grief(match owner {
            Some(Who::Mob(id)) => Some(id),
            Some(Who::Player) => self
                .player_entity_id_by_connection(guest)
                .map(|id| id as u32),
            None => None,
        })
    }
    /// Whether a mod may answer `can_entity_grief` differently from the rule:
    /// the sites that skip their whole work while griefing is off skip it only
    /// when no mod listens.
    pub(in crate::game) fn grief_hooked(&self) -> bool {
        self.native_authoritative()
            && mod_api::__private::listened(mod_api::HookId::EntityMobGriefing)
    }
    /// [`Self::can_entity_grief`] for `entity`, with the rule already read.
    pub(in crate::game) fn entity_grief(&self, entity: u32, rule: bool) -> bool {
        if !self.grief_hooked() {
            return rule;
        }
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return rule;
        };
        let mut can_grief = rule;
        self.native_entity_mob_griefing(mod_api::EntityRef::new(epoch, entity), &mut can_grief);
        can_grief
    }
}

/// The instance a mob effect gives the player; `None` for a creative or
/// spectator player (`immune`) unless it is ambient (the nautilus's Breath).
pub(super) fn mob_effect_instance(
    effect: &'static str,
    ticks: i32,
    amplifier: i32,
    ambient: bool,
    immune: bool,
) -> Option<horizon_client::effects::EffectInstance> {
    if immune && !ambient {
        return None;
    }
    let id = effect.strip_prefix("minecraft:").unwrap_or(effect);
    let mut instance = horizon_client::effects::EffectInstance::new(id, ticks, amplifier);
    instance.ambient = ambient;
    Some(instance)
}
