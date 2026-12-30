//! A player's melee attack (`Player.attack`): the attack strength, critical and sweep attacks, and
//! what a hit on a target that is not a mob does.
use super::*;

#[cfg(test)]
#[path = "tests/melee_hit_tests.rs"]
mod hit_tests;

#[cfg(test)]
#[path = "tests/spawn_protection_tests.rs"]
mod spawn_protection_tests;

impl Game<'_> {
    /// `Player.getAttackStrengthScale(0.5)`.
    pub(super) fn attack_strength_scale(&self) -> f32 {
        self.attack_strength_scale_at(0.5)
            .expect("finite partial tick")
    }

    /// `Player.getAttackStrengthScale(partial)` for the player in place.
    /// Returns `None` for a non-finite partial tick; finite partials are not restricted.
    pub(super) fn attack_strength_scale_at(&self, partial: f32) -> Option<f32> {
        if !partial.is_finite() {
            return None;
        }
        // 1.8.9 had no attack cooldown.
        if self.legacy_rules() {
            return Some(1.0);
        }
        let delay = horizon_client::attack_strength::delay(self.main_hand_attack_speed());
        Some(((self.attack_ticks as f32 + partial) / delay).clamp(0.0, 1.0))
    }

    /// `Player.isSweepAttack`: a charged, grounded sword hit below the movement
    /// limit, which `native_sweep_attack` may force or stop for the hit on `target`.
    pub(super) fn sweep_attack_position(
        &mut self,
        scale: f32,
        crit: bool,
        target: &str,
    ) -> Option<[f64; 3]> {
        // The sweep came with 1.9.
        if self.legacy_rules() {
            return None;
        }
        // Player.getSpeed: the movement speed attribute as it is now (the
        // field is only refreshed by the local movement step, never for a
        // server's player).
        let p = self.player.as_mut()?;
        if let Ok(speed) = p.attribute("minecraft:movement_speed") {
            p.speed = speed as f32;
        }
        if !self.sweep_decision(scale, crit, target) {
            return None;
        }
        let p = self.player.as_ref()?;
        // Mth.sin / Mth.cos of yRot * (PI / 180), from its sine table.
        use horizon_core::geometry::trig;
        let yaw = f64::from(self.yaw * trig::DEG_TO_RAD);
        Some([
            p.position.x - f64::from(trig::sin(yaw)),
            p.position.y + f64::from(p.dimensions.height) * 0.5,
            p.position.z + f64::from(trig::cos(yaw)),
        ])
    }

    /// `Player.doSweepAttack` after a successful hit, in vanilla's order: the
    /// sweep sound, the victims around `target` (its box, and the mob that
    /// was hit, when there is one) and then the arc.
    pub(super) fn sweep_attack(
        &mut self,
        at: [f64; 3],
        from: Option<[f64; 3]>,
        target: Option<(Aabb, mace::Spared)>,
        scale: f32,
    ) {
        self.audio
            .play("minecraft:entity.player.attack.sweep", from, 1.0, 1.0);
        if let Some((area, mob)) = target {
            self.sweep_damage(area, mob, scale);
        }
        let arc = horizon_client::particles::ParticleOptions::simple(
            horizon_client::particles::ParticleType::SweepAttack,
        );
        self.particles.add(&arc, at, [0.0; 3]);
        // Player.sweepAttack's `sendParticles(SWEEP_ATTACK, ..., 0, dx, 0, dz, 0)`:
        // the offset is the one from the player to the particle.
        let origin = from.unwrap_or(at);
        let spread = [at[0] - origin[0], 0.0, at[2] - origin[2]];
        self.lan_send_particles(lan_particles::QueuedParticle {
            dimension: self.dim.id(),
            options: arc.into(),
            state: None,
            at,
            spread,
            speed: [0.0; 3],
            count: 0,
            randomization: 0,
            force: false,
        });
    }

    /// `Player.attack` after a target that is not a mob took the hit:
    /// the sprint knockback sound, a living target's critical hit (`living`:
    /// its entity id; `crit`: whether `melee_damage_with_admission` decided the hit critical,
    /// mods' `critical_hit` included), the `sweep` decided before the hit
    /// (`sweep_before_hit`) around the target's box `area` and the strong or weak sound.
    pub(super) fn attack_effects(
        &mut self,
        area: Aabb,
        sweep: Option<[f64; 3]>,
        living: Option<i32>,
        crit: bool,
        spared: mace::Spared,
        magic: Option<i32>,
    ) {
        let scale = self.attack_strength_scale();
        let full = scale > 0.9;
        let player = self.player.as_ref();
        let from = player.map(|p| [p.position.x, p.position.y, p.position.z]);
        if full && player.is_some_and(|p| p.sprinting) {
            self.audio
                .play("minecraft:entity.player.attack.knockback", from, 1.0, 1.0);
        }
        let crit = living.is_some() && crit;
        if let Some(at) = sweep {
            self.sweep_attack(at, from, Some((area, spared)), scale);
        }
        if crit {
            self.audio
                .play("minecraft:entity.player.attack.crit", from, 1.0, 1.0);
            if let Some(id) = living {
                self.area_critical_hit(id, area, false);
            }
        } else if sweep.is_none() {
            let sound = if full {
                "minecraft:entity.player.attack.strong"
            } else {
                "minecraft:entity.player.attack.weak"
            };
            self.audio.play(sound, from, 1.0, 1.0);
        }
        // Player.magicCrit: the enchantments added damage.
        if let Some(id) = magic {
            self.area_critical_hit(id, area, true);
        }
    }

    /// `critical_hit` around the box `area` of entity `id` (`magic`: the
    /// enchanted hit instead of the crit).
    pub(super) fn area_critical_hit(&mut self, id: i32, area: Aabb, magic: bool) {
        let (feet, size) = (area.bottom_center(), area.size());
        self.critical_hit(
            self.lan_acting,
            id,
            [feet.x, feet.y, feet.z],
            size.x,
            size.y,
            magic,
        );
    }

    /// `Player.canCriticalAttack` for a living target at attack strength
    /// `scale`: falling, off the ground, not in water, not on a ladder, not blind (mobility
    /// restricted), not riding, not sprinting.
    pub(super) fn critical_attack(&self, scale: f32) -> bool {
        let player = self.player.as_ref();
        let falling = player.is_some_and(|p| {
            !p.ground.on_ground
                && p.fall_distance > 0.0
                && !p.fluids.was_touching_water
                && !p.on_climbable
                && !p.sprinting
        });
        let restricted = self.potions.effects.get("blindness").is_some() || self.riding.is_some();
        scale > 0.9 && falling && !restricted
    }

    pub(super) fn strike_painting(&mut self, i: usize) -> bool {
        // BlockAttachedEntity.skipAttackInteraction: a player may not
        // touch a decoration where `mayInteract` refuses (spawn
        // protection, the world border), and the attack goes no further.
        let p = self.paintings[i].pos;
        if !self.may_interact_at(BlockPos::new(p[0], p[1], p[2])) {
            return true;
        }
        // `BlockAttachedEntity.hurtServer` refuses first through `isInvulnerableToBase`.
        if self.native_player_hit_invulnerable(self.paintings[i].id, "minecraft:painting") {
            self.attack_ticks = 0;
        } else {
            self.break_painting(i, true);
        }
        true
    }

    /// Player.attack with the attack-strength charge, crits and knockback.
    pub(super) fn attack(&mut self) -> bool {
        if self.spectator() {
            return false;
        }
        // Painting and frame candidates fire client_targeting on every query,
        // even off the ray. A listener can change its answer between picks.
        // Otherwise only membership checks separate these picks, and a match returns.
        let mut cached = None;
        let mut pick = || {
            if self.paintings.is_empty() && self.item_frames.is_empty() {
                *cached.get_or_insert_with(|| self.pick_entity_hit_at())
            } else {
                self.pick_entity_hit_at()
            }
        };
        if !self.tnts.is_empty()
            && let Some((distance, Some(id))) = pick()
            && self.tnts.iter().any(|tnt| tnt.id as i32 == id)
        {
            if !self.held_range_allows(distance) {
                return false;
            }
            self.attack_primed_tnt(id as u32);
            self.swing_arm();
            return true;
        }
        // A falling block (`FallingBlockEntity.isPickable`) selected by the
        // crosshair takes the click, as primed TNT does: a mob behind it is
        // not attacked through it.
        if !self.falling.is_empty()
            && let Some((distance, Some(id))) = pick()
            && self.falling.iter().any(|f| f.id as i32 == id)
        {
            if !self.held_range_allows(distance) {
                return false;
            }
            self.swing_arm();
            return true;
        }
        if !self.resident_entities.general.rows.is_empty()
            && let Some((distance, Some(id))) = pick()
            && let Some(target @ super::commands::Target::General(_)) = self.level_entity(id)
        {
            if !self.held_range_allows(distance) {
                return false;
            }
            let kind = self.target_type(target);
            let at = self.target_position(target).unwrap_or_default();
            let mut canceled = false;
            let dimension = self.dim.id();
            self.native_attack_entity(dimension, id, &kind, at, &mut canceled);
            if canceled || self.native_left_click_entity_event(id, &kind) {
                return false;
            }
            if !self.entity_is_attackable(target) {
                return false;
            }
            if self.level_entity(id) == Some(target) {
                let ((_, scale, _, _), admitted) = self.melee_damage_with_admission(
                    &kind,
                    false,
                    Some(super::wire_entity_id_to_u32(id)),
                );
                self.attack_nonliving_without_damage(&kind, scale, admitted);
                self.swing_arm();
                return true;
            }
            return false;
        }
        // A painting nearer than the targeted block and mob breaks instead.
        if let Some((i, d)) = self.painting_hit()
            && self.mob_hit().is_none_or(|m| d < m.1)
            && self.before_block(d)
        {
            return self.strike_painting(i);
        }
        // A ghast's fireball or a wind charge in front: turned back.
        if self.attack_redirectable() {
            return true;
        }
        if self.attack_frame()
            || self.attack_armor_stand()
            || self.attack_cushion()
            || self.attack_boat()
            || self.attack_cart()
            || self.attack_dragon()
        {
            return true;
        }
        let Some((index, distance, _)) = self.mob_hit() else {
            return false;
        };
        if !self.before_block(distance) || !self.held_range_allows(distance) {
            return false;
        }
        self.attack_mob(index);
        // Minecraft.startAttack swings after the attack.
        self.swing_arm();
        true
    }
}

impl Game<'_> {}

impl Game<'_> {
    /// `Player.attack` on a mob: the damage, knockback, sweep, particles and
    /// sounds.
    pub(super) fn attack_mob(&mut self, index: usize) {
        let attack = self.attack_of(self.player.as_ref().map_or(0, |p| p.entity_id));
        let target_kind = super::native_hooks::mob_kind(&self.mobs[index]);
        let ((amount, scale, crit, magic), admitted) =
            self.melee_damage_with_admission(&target_kind, true, Some(self.mobs[index].id));
        // Player.onAttack: the hit starts the attack strength again, hurt or not.
        self.attack_ticks = 0;
        if !admitted {
            // Player.attack skips the hurt and its whole tail when the hit has neither
            // base nor enchantment damage (`baseDamage > 0.0F || magicBoost > 0.0F`):
            // no hurt, no `causeExtraKnockback`, no `setLastHurtMob`, no exhaustion.
            return;
        }
        let sweep = self.sweep_attack_position(scale, crit, &target_kind);
        let victim = self.mobs[index].position;
        let (knockback, knockback_attack) =
            self.extra_knockback(&target_kind, Some([victim.x, victim.y, victim.z]), scale);
        let player = self.player.as_ref();
        let from = player.map(|p| [p.position.x, p.position.y, p.position.z]);
        if knockback_attack {
            self.audio
                .play("minecraft:entity.player.attack.knockback", from, 1.0, 1.0);
        }
        let weapon = self.held().cloned();
        let old_health = self.mobs[index].health;
        let source = match from {
            Some(f) => self.attack_source(f),
            None => horizon_client::mobs::Damage::of(horizon_client::mobs::DamageKind::Generic),
        };
        let landed = self.hurt_by_player(index, amount, source);
        if landed && old_health > 0.0 && !self.mobs[index].alive() {
            self.native_kill_event(index);
        }
        if landed {
            // Player.attack: setLastHurtMob only inside `if (wasHurt)` — a
            // refused hit must not summon a tamed wolf onto the target.
            self.set_player_hurt_target(Some(self.mobs[index].id));
            // PLAYER_HURT_ENTITY fired inside `hurt_by_player`, where every
            // player-caused mob hurt passes.
        }
        if let Some(p) = self.player.as_mut() {
            if p.attack_log.len() >= 64 {
                p.attack_log.remove(0);
            }
            p.attack_log.push(horizon_client::health::AttackRecord {
                game_time: p.health.game_time(),
                target: target_kind.clone(),
                id: self.mobs[index].id,
                killed: landed && !self.mobs[index].alive(),
                amount,
                scale,
                crit,
                landed,
                dealt: old_health - self.mobs[index].health,
            });
        }
        if landed {
            if knockback > 0.0 {
                let (xd, zd) = self.extra_knockback_direction();
                if self.legacy_rules() {
                    let m = &mut self.mobs[index];
                    let v = [m.velocity.x, m.velocity.y, m.velocity.z];
                    let [x, y, z] = horizon_client::legacy_combat::extra_knockback(
                        v,
                        f64::from(knockback),
                        (xd, zd),
                    );
                    m.velocity = Vec3::new(x, y, z);
                    m.needs_sync = true;
                } else {
                    let level = crate::game::entity::damage_level_of!(self, &attack);
                    self.mobs[index].knockback_full(
                        level,
                        f64::from(knockback),
                        xd,
                        zd,
                        &source,
                        amount,
                        true,
                    );
                }
                // causeExtraKnockback cuts the attacker's horizontal speed
                // to 0.6 and stops its sprint.
                self.special_attack_slowdown(knockback);
            }
            let mob = &self.mobs[index];
            let actual = old_health - mob.health; // Player.damageStatsAndHearts
            // Player.attack: crit emitter and damage indicator hearts.
            let (feet, width, height) = (
                [mob.position.x, mob.position.y, mob.position.z],
                mob.kind.width,
                mob.kind.height,
            );
            self.award_custom_stat("damage_dealt", (actual * 10.0).round() as i32);
            if crit {
                self.critical_hit(
                    self.lan_acting,
                    self.mobs[index].id as i32,
                    feet,
                    width,
                    height,
                    false,
                );
            }
            // Player.attackVisualEffects: magicCrit when the enchantments added damage.
            if magic {
                self.critical_hit(
                    self.lan_acting,
                    self.mobs[index].id as i32,
                    feet,
                    width,
                    height,
                    true,
                );
            }
            if actual > 2.0 {
                let indicator = horizon_client::particles::ParticleOptions::simple(
                    horizon_client::particles::ParticleType::DamageIndicator,
                );
                self.particles.send_particles(
                    &indicator,
                    [feet[0], feet[1] + height * 0.5, feet[2]],
                    [0.1, 0.0, 0.1],
                    0.2,
                    (actual * 0.5) as u32,
                );
                // The players a server serves are sent them too.
                self.lan_send_particles(lan_particles::QueuedParticle {
                    dimension: self.dim.id(),
                    options: indicator.into(),
                    state: None,
                    at: [feet[0], feet[1] + height * 0.5, feet[2]],
                    spread: [0.1, 0.0, 0.1],
                    speed: [0.2; 3],
                    count: (actual * 0.5) as u32 as i32,
                    randomization: 0,
                    force: false,
                });
            }
            self.remember_mob_player_credit(self.mobs[index].id);
            let sound = if crit {
                "minecraft:entity.player.attack.crit"
            } else if scale > 0.9 {
                "minecraft:entity.player.attack.strong"
            } else {
                "minecraft:entity.player.attack.weak"
            };
            // Player.playServerSideSound: at the player. A critical hit a mod
            // let sweep has both sounds (attackVisualEffects).
            if let Some(at) = sweep {
                let target = (
                    self.mobs[index].bounds(),
                    mace::Spared::Mob(self.mobs[index].id),
                );
                self.sweep_attack(at, from, Some(target), scale);
            }
            if crit || sweep.is_none() {
                self.audio.play(sound, from, 1.0, 1.0);
            }
            // The hurt or death sound the mob raised (getHurtSound / getDeathSound,
            // its voice pitch from its own random).
            let queued = std::mem::take(&mut self.mobs[index].outbox);
            let mut infested = Vec::new();
            for event in queued {
                match event {
                    horizon_client::mobs::MobEvent::Sound(s, at, volume, pitch) => {
                        self.audio.play(
                            &horizon_client::mobs::entity_sounds::full_id(s),
                            Some(at),
                            volume,
                            pitch,
                        );
                    }
                    horizon_client::mobs::MobEvent::SourcedSound(s, source, at, volume, pitch) => {
                        self.audio.play_on(
                            source.index(),
                            &horizon_client::mobs::entity_sounds::full_id(s),
                            Some(at),
                            volume,
                            pitch,
                        );
                    }
                    horizon_client::mobs::MobEvent::Infested { at, velocities } => {
                        infested.push((at, velocities))
                    }
                    other => {
                        // Left for the end of the tick.
                        self.mobs[index].outbox.push(other);
                    }
                }
            }
            for (at, velocities) in infested {
                self.spawn_infested(at, velocities);
            }
            self.weapon_hit(
                index,
                weapon.as_ref(),
                creatures::damage_type(source.kind, true),
            );
            // Player.attack: causeFoodExhaustion(0.1F) only when the hit hurt
            // (inside `if (wasHurt)`), after damageStatsAndHearts.
            if let Some(p) = self.player.as_mut()
                && !self.creative
            {
                p.cause_food_exhaustion(0.1);
            }
        } else {
            self.audio
                .play("minecraft:entity.player.attack.nodamage", from, 1.0, 1.0);
        }
    }

    /// `Player.attack`'s critical decision for an admitted living hit. The
    /// server-only API runs first; the wider hook inherits its changes.
    pub(super) fn decide_critical_hit(
        &mut self,
        target: &str,
        vanilla: bool,
        multiplier: &mut f32,
    ) -> bool {
        let mut critical = vanilla;
        if self.is_logical_server() {
            self.native_critical_hit(target, vanilla, &mut critical, multiplier);
        }
        self.native_critical_hit_v2(target, vanilla, &mut critical, multiplier);
        critical
    }

    /// `Player.attack`'s damage against `target_kind` (with the attack
    /// strength and whether it is a critical hit): the weapon and effects
    /// scaled by the attack strength, a mace's smash, the critical hit, then
    /// enchantments. With it, whether the hit is admitted: Player.attack runs
    /// its hurt and tail only for `baseDamage > 0.0F || magicBoost > 0.0F`,
    /// decided before the item's damage bonus, whatever the target is. Keep
    /// that predicate with the one damage evaluation, including its RNG draws.
    pub(super) fn melee_damage_with_admission(
        &mut self,
        target_kind: &str,
        living: bool,
        victim: Option<u32>,
    ) -> ((f32, f32, bool, bool), bool) {
        if self.legacy_rules() {
            let hit = self.legacy_melee_damage(target_kind, living);
            return (hit, hit.0 > 0.0);
        }
        let hand_damage = self.attack_damage();
        // Riptide's spin replaces the attack damage attribute.
        let spin = self.player.as_ref().map_or(0.0, |p| p.auto_spin_attack_dmg);
        let damage = if spin > 0.0 { spin } else { hand_damage };
        let scale = self.attack_strength_scale();
        // getEnchantedDamage(target, damage, source) - damage, taken before the
        // attack strength scales the base damage.
        let enchant_bonus = self.enchanted_damage(target_kind, damage, victim) - damage;
        let mut amount = damage * (0.2 + scale * scale * 0.8);
        // Player.attack decides the critical hit only for a hit with base or
        // enchantment damage: checked before the mace's smash bonus is added.
        let damaging = amount > 0.0 || enchant_bonus * scale > 0.0;
        // Item.getAttackDamageBonus (a mace's smash), before the critical hit.
        let origin = victim.and_then(|id| self.entity_origin(id));
        amount += self.smash_damage_bonus(target_kind, origin);
        let vanilla_crit = living && self.critical_attack(scale);
        let mut crit = vanilla_crit;
        let mut multiplier = if vanilla_crit { 1.5 } else { 1.0 };
        if living && damaging {
            crit = self.decide_critical_hit(target_kind, vanilla_crit, &mut multiplier);
        }
        if crit {
            amount *= multiplier;
        }
        // Enchantment damage (sharpness, smite, bane) scaled by the attack strength.
        amount += enchant_bonus * scale;
        ((amount, scale, crit, enchant_bonus * scale > 0.0), damaging)
    }
}
