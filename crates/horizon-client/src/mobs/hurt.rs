//! Damage intake, armor/resistance/absorption soak, knockback, and death protection (`Mob::hurt_server`).
use super::{
    Aim, Damage, DamageKind, Mob, MobEvent, Species, StoredEffect, Who, ai, aquatic, armadillo,
    armor, axolotl, camel, drops, enderman, entity_sounds, equine, gear, golem, hurt_by,
    infested_silverfish, living, raider, shulker, sulfur_cube, warden, wolf,
};
use crate::health::{DamageContainer, DamageLevel, Reduction};
use horizon_core::random::LegacyRandom;

impl Mob {
    /// The player hit this mob (melee): LivingEntity.hurt with knockback.
    pub fn hurt(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        from: Option<[f64; 3]>,
    ) -> bool {
        let source = match from {
            Some(f) => Damage::player(f),
            None => Damage::of(DamageKind::Generic),
        };
        self.damage(level, amount, source)
    }
    /// LivingEntity.hurtServer: invulnerability frames, armor, knockback and
    /// the last-hurt-by bookkeeping goals read.
    /// `damage` of a blow whose causing entity is `aim` (`SulfurCube.knockback` reads it).
    pub fn damage_aimed(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        source: Damage,
        aim: Option<Aim>,
    ) -> bool {
        self.attacker_aim = aim;
        let hurt = self.damage(level, amount, source);
        self.attacker_aim = None;
        hurt
    }
    /// `hurtServer` of `amount` from `source` in `level`.
    pub fn damage(&mut self, level: &mut DamageLevel<'_>, amount: f32, source: Damage) -> bool {
        self.damage_with(level, amount, source, None)
    }
    /// `LivingEntity.hurtServer`'s partial mob adapter, with health reductions inline.
    /// `damage` by a source with a weapon: `armor_effectiveness` runs the
    /// weapon's armor-effectiveness enchantments (breach) over the armor fraction, with the
    /// level's random.
    pub fn damage_with(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        source: Damage,
        armor_effectiveness: Option<&mut dyn FnMut(f32, &mut LegacyRandom) -> f32>,
    ) -> bool {
        // `Guardian.hurtServer`'s spikes answer its attacker before
        // `super.hurtServer`'s guards.
        hurt_by::before_hurt(self, &source);
        // Enderman.hurtServer: past `isInvulnerableTo`, the teleport draw
        // follows `super.hurtServer` whatever it answered (a hurt cooldown, a
        // dead enderman), its hurt sound's pitch included.
        let enderman = self.species() == Species::Enderman;
        let mut passed_invulnerability = false;
        let hurt = self.hurt_server(
            level,
            amount,
            source,
            armor_effectiveness,
            &mut passed_invulnerability,
        );
        if enderman && passed_invulnerability {
            enderman::after_hurt(self, &source);
        } else if self.species() == Species::Warden && !self.extra.client_side {
            // Warden.hurtServer reacts to the source even if the base
            // living hurt was rejected (for example during hurt cooldown).
            warden::hurt(self, &source, level.attack());
        }
        hurt
    }
    fn hurt_server(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        source: Damage,
        armor_effectiveness: Option<&mut dyn FnMut(f32, &mut LegacyRandom) -> f32>,
        passed_invulnerability: &mut bool,
    ) -> bool {
        self.hurt_tail_ran = false;
        axolotl::before_damage(self, amount, &source);
        raider::note_hurt(self);
        // SulfurCube.hurtServer: the priming and a block's immune knockback
        // come before LivingEntity's checks, so a primed (invulnerable) cube
        // is still knocked about.
        if self.species() == Species::SulfurCube
            && !sulfur_cube::accepts_damage(self, level, &source, amount)
        {
            // `SulfurCube.hurtServer` returns true for the blows it shrugs off and only knocks
            // about, so `Player.attack` goes on with its extra knockback and its aftermath.
            return sulfur_cube::immune_to(&source);
        }
        // `Entity.hurt` on a client level does nothing: a client copy refuses before
        // any invulnerability observation or hook, as `refuses_damage` does for the rest.
        if self.extra.client_side {
            return false;
        }
        let reflected = self.reflected_fireball(&source, level.attack());
        if self.invulnerable_to_attempt(level, &source, reflected) {
            return reflected;
        }
        *passed_invulnerability = true;
        if !self.alive() {
            return false;
        }
        if !self.attacker_allows_damage(level, &source)
            || !ai::accepts_damage(self, &source, amount, level.attack())
        {
            return false;
        }
        // LivingEntity.hurtServer refuses fire before hooks and damage processing.
        if source.is_fire() && self.has_effect("minecraft:fire_resistance") {
            // Ghast.hurtServer reports success for a reflected fireball even
            // when LivingEntity refuses its health damage.
            return reflected;
        }
        // IronGolem.hurtServer: the crack level before the damage, compared after.
        let crackiness = (self.species() == Species::IronGolem).then(|| golem::crackiness(self));
        let mut amount = if reflected { 1000.0 } else { amount };
        if self.species() == Species::Armadillo {
            amount = armadillo::reduce_damage(self, amount);
        }
        // LivingEntity.hurtServer, past its guards: the hit's damage sequence starts, and
        // `LivingIncomingDamageEvent` may change or cancel it.
        let mut container = DamageContainer::new(amount);
        let victim = self.victim();
        let canceled = level.incoming_canceled(
            crate::health::Hurting::Mob(self, &source),
            victim,
            &mut container,
        );
        // A hook that cancels the hit may still push or play a sound.
        self.apply_hit_writes(level);
        if canceled {
            // Ghast.hurtServer: true for a reflected fireball whatever
            // super.hurtServer did.
            return reflected;
        }
        amount = container.new_damage();
        if amount < 0.0 {
            amount = 0.0;
        }
        // LivingEntity.applyItemBlocking: no mob raises a blocking item, but a native
        // mod may block for it.
        let blocked = if amount > 0.0 {
            level
                .shield_block(
                    crate::health::Hurting::Mob(self, &source),
                    amount,
                    crate::health::no_block(amount),
                )
                .map_or(0.0, |b| b.blocked_damage)
        } else {
            0.0
        };
        self.apply_hit_writes(level);
        amount -= blocked;
        container.record_block(blocked);
        // #damages_helmet: falling anvils, blocks and stalactites.
        if matches!(
            source.kind,
            DamageKind::FallingBlock | DamageKind::FallingAnvil | DamageKind::FallingStalactite
        ) && self.extra.head_id().is_some()
        {
            amount *= 0.75;
        }
        // LivingEntity.hurtServer: `#freeze_hurts_extra_types` take five times.
        if source.kind == DamageKind::Freeze
            && matches!(
                self.species(),
                Species::Strider | Species::Blaze | Species::MagmaCube
            )
        {
            amount *= 5.0;
        }
        if !amount.is_finite() {
            amount = f32::MAX;
        }
        // LivingEntity.hurtServer: inside the hurt cooldown a hit is compared
        // with `lastHurt` by this incoming amount, before armor and Resistance,
        // and `actuallyHurt` gets only what it adds.
        let incoming = amount;
        let cooldown = self.invulnerable as f32 > 10.0;
        if cooldown {
            if incoming <= self.last_hurt {
                return false;
            }
            amount = incoming - self.last_hurt;
        }
        // LivingEntity.getDamageAfterArmorAbsorb asks `hurtArmor` *before*
        // `CombatRules.getDamageAfterAbsorb`, so a worn piece wears by the
        // damage the armour, toughness and enchantment reductions have not
        // touched yet, and only a hit outside `#bypasses_armor` asks at all.
        let armor_hit = (!source.bypasses_armor() && amount > 0.0).then_some(amount);
        let entered = amount;
        let armor_ran = !source.bypasses_armor();
        if armor_ran {
            let (armor, armor_toughness) = armor::values(self);
            if armor > 0.0 {
                // CombatRules.getDamageAfterAbsorb
                let toughness = 2.0 + armor_toughness / 4.0;
                let effective = (armor - amount / toughness).clamp(armor * 0.2, 20.0);
                let mut fraction = effective / 25.0;
                if let Some(modify) = armor_effectiveness {
                    fraction = modify(fraction, level.random()).clamp(0.0, 1.0);
                }
                amount *= 1.0 - fraction;
            }
        }
        amount = container.reduce(
            Reduction::Armor,
            entered,
            entered - amount,
            amount,
            armor_ran,
        );
        let after_armor = amount;
        // LivingEntity.getDamageAfterMagicAbsorb: Resistance takes 20% per level off
        // (`#bypasses_resistance` and `#bypasses_effects` skip it) ...
        let mut resisted = false;
        if !source.kind.bypasses_effects()
            && !source.kind.bypasses_resistance()
            && let Some(&StoredEffect { amplifier: amp, .. }) = self
                .extra
                .effects
                .iter()
                .find(|e| e.id == "minecraft:resistance")
        {
            let remainder = 25i32.wrapping_sub(amp.wrapping_add(1).wrapping_mul(5));
            let before = amount;
            amount = (amount * remainder as f32 / 25.0).max(0.0);
            resisted = true;
            // ... and a `ServerPlayer` causing entity is credited with what it took, in
            // tenths (`Stats.DAMAGE_DEALT_RESISTED`).
            let taken = before - amount;
            if taken > 0.0 && taken < 3.402_823_5e37 && matches!(source.attacker, Some(Who::Player))
            {
                self.dealt_resisted = self
                    .dealt_resisted
                    .saturating_add((taken * 10.0).round() as i32);
            }
            // actuallyHurt is void: zero health damage still lets hurtServer set hurt state.
        }
        amount = container.reduce(
            Reduction::MobEffects,
            after_armor,
            after_armor - amount,
            amount,
            resisted,
        );
        let after_effects = amount;
        // ... then, with damage left and outside `#bypasses_enchantments` (a
        // warden's sonic boom), CombatRules.getDamageAfterMagicAbsorb's
        // enchantment protection (#11308), which `#bypasses_effects` skips too.
        let enchanted =
            amount > 0.0 && !source.kind.bypasses_enchantments() && !source.kind.bypasses_effects();
        if enchanted {
            let epf = match level.tags() {
                Some(items) => {
                    let attack = level.attack();
                    self.enchantment_protection(items, &source, attack, level.random())
                }
                // A level without the enchantment registry knows the vanilla protections.
                None => gear::protection(self, source.kind),
            };
            if epf > 0.0 {
                amount *= 1.0 - epf.min(20.0) / 25.0;
            }
        }
        amount = container.reduce(
            Reduction::Enchantments,
            after_effects,
            after_effects - amount,
            amount,
            enchanted,
        );
        let after_enchantments = amount;
        // Witch.getDamageAfterMagicAbsorb: none from its own doing, else
        // 85% less from `#witch_resistant_to`.
        let witch = self.species() == Species::Witch;
        if witch {
            if source.attacker == Some(Who::Mob(self.id)) {
                amount = 0.0;
            } else if matches!(
                source.kind,
                DamageKind::Magic
                    | DamageKind::IndirectMagic
                    | DamageKind::SonicBoom
                    | DamageKind::Thorns
            ) {
                amount *= 0.15;
            }
        }
        amount = container.reduce(
            Reduction::InnateResistance,
            after_enchantments,
            after_enchantments - amount,
            amount,
            witch,
        );
        camel::actually_hurt(self);
        // Wolf.actuallyHurt: wolf armor takes the damage instead of the wolf.
        let absorbed = wolf::armor_absorbs(self, &source);
        let mut knock = true;
        let window = cooldown;
        container.record_should_cause_side_effects(!window);
        if window {
            container.record_reduction(Reduction::Invulnerability, self.last_hurt);
        }
        let mut dealt = amount;
        // The cooldown the hit leaves: what is left of it within it, else vanilla's 20 or
        // what `LivingIncomingDamageEvent` set.
        if window {
            container.set_post_attack_invulnerability_ticks(self.invulnerable);
        }
        // Wolf.actuallyHurt keeps a hit its armor takes away from LivingEntity.actuallyHurt.
        if !absorbed {
            container.enter_pre(dealt);
            level.damage_pre(crate::health::Hurting::Mob(self, &source), &mut container);
            self.apply_hit_writes(level);
            dealt = container.capture_inflicted();
        }
        let mut through = 0.0;
        if absorbed {
            wolf::hurt_armor(self, dealt);
        } else {
            through = self.soak_hit(dealt, &source, &container);
            container.record_reduction(Reduction::Absorption, dealt - through);
            self.health -= through;
        }
        // `lastHurt` takes what Pre left: vanilla's value plus what Pre
        // added, so a hit no listener changes keeps vanilla's.
        self.last_hurt = incoming + container.pre_change();
        self.invulnerable = container.post_attack_invulnerability_ticks();
        if window {
            knock = false;
        } else {
            self.hurt_time = 10;
        }
        // LivingEntity.actuallyHurt: a hit that reaches the health is
        // recorded (`CombatTracker.recordDamage`), with the fall it ends;
        // Wolf.actuallyHurt keeps a hit its armor takes out of it.
        if !absorbed && dealt != 0.0 {
            self.record_damage(source, dealt);
        }
        container.record_health_damage(through);
        // LivingEntity.hurtArmor: `Horse` and `Wolf` override it, and both hand
        // `doHurtEquipment` the body slot alone — the wolf's only on a hit its
        // armour did not take (`Wolf.actuallyHurt`). A player's four pieces
        // have their own, so the other "body slot" species — donkey, mule,
        // llama, camel, the skeleton and zombie horses — wear nothing.
        // The wolf's own armour wears here, inside the hit, before the next one
        // reads the slot (`Wolf.canArmorAbsorb`); a body item of another kind
        // wears on the host, which knows its maximum and Unbreaking.
        if let Some(damage) = armor_hit
            && self.extra.body_id().is_some()
        {
            if wolf::wears_body(self, absorbed) {
                wolf::wear_body(self, damage);
            } else if self.species() == Species::Horse
                || (self.species() == Species::Wolf && !absorbed)
            {
                self.outbox.push(MobEvent::ArmorHurt {
                    mob: self.id,
                    amount: damage,
                    source: crate::health::mob_source(&source, level.attack()),
                });
            }
        }
        // Animal.actuallyHurt: damage taken ends love mode (`resetLove`).
        if drops::is_animal(self.species()) {
            self.extra.in_love = 0;
        }
        // A hit blocked whole is not a success: vanilla records the source and runs the
        // effects' `onMobHurt` only for a success.
        let success = blocked <= 0.0 || amount > 0.0;
        if success {
            self.last_damage = Some((source, i64::from(self.age)));
            self.last_direct_nbt = level.attack().direct_nbt.clone();
        }
        self.last_direct = None;
        self.last_direct_holder = None;
        hurt_by::resolve(self, &source);
        // dealDefaultKnockback, unless the damage type is tagged no_knockback or
        // the hit was blocked whole; a source without a position knocks in a
        // random direction.
        if knock && !source.no_knockback() && !(blocked > 0.0 && amount <= 0.0) {
            // dealDefaultKnockback: a projectile knocks the way it travelled
            // (`calculateHorizontalHurtKnockbackDirection`), else from the source's position.
            let (dx, dz) = match self.projectile_motion {
                Some([x, z]) => (-x, -z),
                None => source.from.map_or((0.0, 0.0), |f| {
                    (f[0] - self.position.x, f[2] - self.position.z)
                }),
            };
            self.knockback(level, f64::from(0.4f32), dx, dz, &source, amount);
        }
        ai::after_hurt(self, &source);
        if self.health <= 0.0 {
            self.health = 0.0;
            // `LivingEntity.hurtServer`: a killing blow is taken by a
            // `death_protection` item in either hand instead of dying.
            self.use_death_protection(level, &source);
        }
        self.remember_accepted_hit(level, &source, success);
        if knock {
            // playHurtSound (Mob: also resets the ambient sound clock) or the
            // death sound: makeSound draws the voice pitch whenever there is a sound.
            let dead = !self.alive();
            // Wolf.getHurtSound: the armor's own sound when it takes the hit.
            let sound = if !dead
                && !level
                    .attack()
                    .plays_hurt_sound(level.tags(), crate::health::source_damage_type(source))
            {
                ""
            } else if absorbed {
                "item.wolf_armor.damage"
            } else {
                entity_sounds::voices(self)[if dead { 2 } else { 1 }]
            };
            if !dead {
                self.ambient_timer = self.ambient_interval().wrapping_neg();
            }
            if !sound.is_empty() {
                let pitch = self.voice_pitch();
                if !self.silent {
                    let sound = self.played_sound(sound, ai::sound_volume(self), pitch);
                    self.outbox.push(sound);
                }
            }
            // playSecondaryHurtSound: a thorns hit sounds where the mob
            // stands, silent or not, on HOSTILE for anything but a player.
            if source.kind == DamageKind::Thorns {
                let at = [self.position.x, self.position.y, self.position.z];
                self.outbox.push(MobEvent::SourcedSound(
                    "enchant.thorns.hit",
                    mod_api::SoundSource::Hostile,
                    at,
                    1.0,
                    1.0,
                ));
            }
        }
        // IronGolem.hurtServer: a new crack level plays the damage sound.
        if let Some(before) = crackiness
            && before != golem::crackiness(self)
            && !self.silent
        {
            let at = [self.position.x, self.position.y, self.position.z];
            self.outbox
                .push(MobEvent::Sound("entity.iron_golem.damage", at, 1.0, 1.0));
        }
        // LivingEntity.hurtServer ends with MobEffectInstance.onMobHurt, so
        // Infested draws from the mob's random here, before a subclass's own
        // draws after `super.hurtServer` (an enderman's or a shulker's
        // teleport), and its silverfish come out where the mob was hurt.
        if success && self.has_effect("minecraft:infested") {
            let look = self.view_vector();
            let velocities = infested_silverfish(&mut self.random, look);
            if !velocities.is_empty() {
                let at = [
                    self.position.x,
                    self.position.y + f64::from(self.height()) / 2.0,
                    self.position.z,
                ];
                self.outbox.push(MobEvent::Infested { at, velocities });
            }
        }
        // The last of `LivingEntity.hurtServer`: `LivingDamageEvent.Post`, health taken or not.
        level.damage_post(crate::health::Hurting::Mob(self, &source), &container);
        self.apply_hit_writes(level);
        // Shulker.hurtServer: the low-health teleport roll after `super.hurtServer`.
        if success && self.species() == Species::Shulker {
            shulker::after_hurt(self);
        }
        // Squid.hurtServer: a squid hurt after a living entity hit it squirts ink.
        if matches!(self.species(), Species::Squid | Species::GlowSquid)
            && self.ai.last_hurt_by.is_some()
        {
            aquatic::spawn_ink(self);
        }
        // AbstractHorse.hurtServer: the rear roll after the hurt.
        if equine::is_equine(self.species()) {
            equine::after_hurt_server(self);
        }
        // GlowSquid.hurtServer dims the squid only when Squid.hurtServer took the
        // hit, which it reports only for a living entity's blow: environmental
        // damage (suffocation, a campfire, drying out) leaves the glow alone.
        if self.species() == Species::GlowSquid && self.ai.last_hurt_by.is_some() {
            aquatic::hurt_server(self);
        }
        // Squid.hurtServer (also GlowSquid's result): parent health damage has
        // happened, but without a last living attacker the subclass returns false.
        // The `LivingEntity.hurtServer` tail ran: past this point every early
        // return above is behind us, so `PLAYER_HURT_ENTITY` may fire.
        self.hurt_tail_ran = true;
        success
            && (!matches!(self.species(), Species::Squid | Species::GlowSquid)
                || self.ai.last_hurt_by.is_some())
    }
    /// `damage` by a source whose direct entity is `direct` (an entity type id), which `source`
    /// cannot carry: `DamageSources.indirectMagic(potion or cloud, owner)`.
    pub fn damage_by(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        source: Damage,
        direct: &'static str,
    ) -> bool {
        // Enderman.hurtServer: only a thrown potion skips the teleport draw;
        // a lingering cloud's `indirect_magic` goes through it.
        let cloud = self.species() == Species::Enderman
            && direct == "minecraft:area_effect_cloud"
            && !self.removed
            && !self.is_invulnerable_to(&source);
        let hurt = self.damage(level, amount, source);
        if cloud {
            enderman::teleport_chance(self, &source);
        }

        if hurt {
            self.last_direct = Some(Some(direct.to_owned()));
        }
        hurt
    }
    /// [`Mob::soak_absorption`] for a hit from `source`: `LivingEntity.actuallyHurt`
    /// credits a `ServerPlayer` attacker with the absorbed damage in tenths.
    fn soak_hit(&mut self, damage: f32, source: &Damage, container: &DamageContainer) -> f32 {
        let through = self.soak_absorption(damage, container);
        let absorbed = damage - through;
        if absorbed > 0.0
            && absorbed < 3.402_823_5e37
            && matches!(source.attacker, Some(Who::Player))
        {
            self.dealt_absorbed = self
                .dealt_absorbed
                .saturating_add((absorbed * 10.0).round() as i32);
        }
        through
    }
    /// `LivingEntity.actuallyHurt`: the absorption amount takes the damage first;
    /// what is left reaches the health.
    /// A modifier registered for the absorption reduction (`container`) changes what the
    /// hearts take, within the damage and the hearts there are.
    pub fn soak_absorption(&mut self, damage: f32, container: &DamageContainer) -> f32 {
        let mut through = (damage - self.absorption).max(0.0);
        if let Some(taken) = container.modified_reduction(
            Reduction::Absorption,
            damage - through,
            damage.min(self.absorption),
        ) {
            through = damage - taken;
        }
        let left = self.absorption - (damage - through);
        // LivingEntity.setAbsorptionAmount clamps the remainder to the attribute maximum.
        self.absorption = if left < 0.0 {
            0.0
        } else {
            left.min(armor::max_absorption(self))
        };
        through
    }
    /// `LivingEntity.checkTotemDeathProtection`: the first hand with a
    /// `death_protection` stack uses one item up, the mob survives at 1 health
    /// with that component's `death_effects`, and entity event 35 tells the
    /// clients.
    fn use_death_protection(&mut self, level: &mut DamageLevel<'_>, source: &Damage) -> bool {
        // `DamageTypeTags.BYPASSES_INVULNERABILITY`: the void and /kill take it.
        if source.kind.bypasses_invulnerability() {
            return false;
        }
        // `getItemInHand`: the main hand first. The game reads the components
        // (`hand_protection`); before it has, the totem is the only item in the
        // shipped data with `minecraft:death_protection`.
        const TOTEM: &str = "minecraft:totem_of_undying";
        let (main, off) = match self.extra.hand_protection.clone() {
            Some(h) => (h.main, h.off),
            None => {
                let totem = || Some(living::totem_death_effects());
                (
                    (self.extra.main_hand_id() == Some(TOTEM))
                        .then(totem)
                        .flatten(),
                    (self.extra.off_hand_id() == Some(TOTEM))
                        .then(totem)
                        .flatten(),
                )
            }
        };
        let effects = if let Some((slot, effects)) = main
            .map(|e| (horizon_items::equipment::MAINHAND, e))
            .or_else(|| off.map(|e| (horizon_items::equipment::OFFHAND, e)))
        {
            if level.totem_canceled(
                crate::health::Hurting::Mob(self, source),
                slot == horizon_items::equipment::OFFHAND,
            ) {
                return false;
            }
            let remaining = self.extra.slot_stack(slot).cloned().and_then(|mut s| {
                s.count -= 1;
                (s.count > 0).then_some(s)
            });
            self.extra.set_slot_stack(slot, remaining);
            self.extra.hand_protection = None;
            effects
        } else if let Some(stack) =
            level.death_protection_item(crate::health::Hurting::Mob(self, source))
        {
            // The hook that supplied a non-hand stack owns consuming its slot.
            let info = level.items().and_then(|items| items.get(&stack.item));
            match stack.death_protection(info) {
                Some(effects) => effects.to_vec(),
                None if info.is_none()
                    && stack.item.as_ref() == TOTEM
                    && stack
                        .data()
                        .is_none_or(|d| d.other("!minecraft:death_protection").is_none()) =>
                {
                    living::totem_death_effects()
                }
                None => Vec::new(),
            }
        } else {
            return false;
        };
        self.health = 1.0;
        for effect in &effects {
            self.apply_consume_effect(level, effect);
        }
        let at = [self.position.x, self.position.y, self.position.z];
        self.outbox.push(MobEvent::EntityEvent {
            mob: self.id,
            event: 35,
            at,
        });
        true
    }
}
