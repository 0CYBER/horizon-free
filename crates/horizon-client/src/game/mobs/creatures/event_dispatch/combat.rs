//! Applying mob attacks and the effects that depend on the last blow.
use super::super::{
    Aabb, Damage, DamageKind, Game, MobEvent, RandomSource, Result, Species, Vec3, Who,
};
use crate::game::piston_push::Lid;

impl Game<'_> {
    pub(super) fn mob_melee_player(
        &mut self,
        amount: f32,
        from: [f64; 3],
        attacker: u32,
        motion: Option<(f64, bool)>,
        effect: Option<(&'static str, i32, i32)>,
    ) {
        self.combat.melee_mob = Some(attacker);
        // `Mob.doHurtTarget`: the held weapon's damage effects
        // and attack bonus run over the base amount first.
        let (amount, kind) = self.mob_melee_amount_on_player(attacker, amount, motion);
        let snapshot = self.mob_weapon_snapshot(attacker);
        self.combat.hit_landed = self.attack_hits_player(amount, from, &kind);
        if self.combat.hit_landed {
            if let Some(snapshot) = snapshot {
                self.mob_weapon_post_attack_on_player(snapshot, &kind);
            }
            if let Some((effect, ticks, amplifier)) = effect {
                self.give_player_effect(effect, ticks, amplifier);
            }
        }
    }

    pub(super) fn mob_damage_player(
        &mut self,
        amount: f32,
        from: [f64; 3],
        kind: &'static str,
        attack: bool,
        wielder: Option<u32>,
    ) {
        self.combat.post_attack = attack;
        let wielder = wielder.and_then(|id| self.mob_weapon_snapshot(id));
        // The landed hit of this blow, as `AttackPlayer` records
        // it: what follows it in the batch (`IgniteIfHit`, a
        // spear stab's Fire Aspect, `RememberHurtTarget`) runs only
        // if it hurt.
        self.combat.hit_landed = self.mob_hits_player(amount, from, kind);
        if self.combat.hit_landed
            && let Some(wielder) = wielder
        {
            self.mob_weapon_post_attack_on_player(wielder, kind);
        }
    }

    pub(super) fn record_mob_hurt_target(
        &mut self,
        attacker: u32,
        target: Who,
        require_damage: bool,
    ) {
        if !require_damage || self.combat.hit_landed {
            let id = match target {
                Who::Mob(id) => id,
                Who::Player => self.own_entity_id() as u32,
            };
            self.set_mob_hurt_target(attacker, Some(id));
        }
    }

    pub(super) fn set_event_velocity(&mut self, target: Who, velocity: [f64; 3]) {
        let v = Vec3::new(velocity[0], velocity[1], velocity[2]);
        match target {
            Who::Player => {
                if let Some(p) = self.player.as_mut() {
                    p.velocity = v;
                }
            }
            Who::Mob(id) => {
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                    m.velocity = v;
                }
            }
        }
    }

    pub(super) fn remove_eaten_mob(&mut self, target: u32) {
        // The bite that killed it ran `LivingEntity.die` (loot, such
        // as a magma cube's froglight, and experience) before
        // `eatEntity` removes it: a removed mob never reaches the
        // next tick's deaths, so it dies here first.
        if let Some(m) = self
            .mobs
            .iter()
            .find(|m| m.id == target && !m.alive() && !m.removed)
            .cloned()
        {
            if self.died.insert(target) {
                self.mob_died(&m);
            }
            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == target) {
                m.removed = true;
            }
        }
    }

    pub(super) fn push_event_target(&mut self, target: Who, velocity: [f64; 3]) {
        let v = Vec3::new(velocity[0], velocity[1], velocity[2]);
        match target {
            Who::Player => {
                if let Some(p) = self.player.as_mut() {
                    p.velocity = p.velocity.add_vector(v);
                }
            }
            Who::Mob(id) => {
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                    m.velocity = m.velocity.add_vector(v);
                }
            }
        }
    }

    pub(super) fn ram_knockback_stand(
        &mut self,
        stand: u32,
        power: f64,
        x: f64,
        z: f64,
        source: Damage,
    ) {
        let attack = self.attack_of_who(source.attacker);
        let causing = match source.attacker {
            Some(Who::Mob(id)) => id as i32,
            _ => 0,
        };
        // `RamTarget.tick` pushes with `mobAttack`, not its hurt's source.
        let hurt = horizon_client::health::HurtSource {
            damage_type: "minecraft:mob_attack",
            causing,
            direct: causing,
            position: None,
        };
        let mut knock = horizon_client::health::Knock {
            strength: power,
            x,
            z,
        };
        let pushed = horizon_client::health::Hurting::ArmorStand(stand as i32, hurt);
        let level = crate::game::entity::damage_level_of!(self, &attack);
        // The short entry, as a mob's push (`knockback(power, x, z, source, damage)`).
        let canceled =
            level.through_short_knockback(|level| level.knockback_canceled(pushed, &mut knock));
        if !canceled {
            self.knock_armor_stand(stand, knock);
        }
    }

    pub(super) fn push_shulker_lid(&mut self, shulker: u32, area: Aabb, delta: [f64; 3]) {
        let (lid, delta) = (
            Lid::Shulker(shulker),
            Vec3::new(delta[0], delta[1], delta[2]),
        );
        // A client of a server pushes only its own player, as
        // the shulker box's lid does.
        if self.remote.is_some() {
            self.lid_push_local(lid, area, delta);
        } else {
            self.lid_push(lid, area, delta);
        }
    }

    pub(super) fn mob_stab_effects(
        &mut self,
        attacker: u32,
        target: u32,
        damage_type: &'static str,
    ) {
        // `LivingEntity.stabAttack`: doPostAttackEffects only
        // when the stab dealt its damage. An unregistered
        // `damage_type` id is dropped by vanilla, leaving the
        // spear's own source.
        if self.combat.hit_landed {
            let damage_type = if self.health_resources.damage.id(damage_type).is_some() {
                damage_type
            } else {
                "minecraft:spear"
            };
            self.stab_post_attack(attacker, target, damage_type);
        }
    }

    pub(super) fn iron_golem_strike(&mut self, target: Who, amount: f32, source: Damage) {
        // IronGolem.doHurtTarget: the toss only follows a hit that
        // landed, scaled by the target's KNOCKBACK_RESISTANCE.
        let hurt = match target {
            Who::Player => {
                let from = source.from.unwrap_or_default();
                self.attack_hits_player(amount, from, "minecraft:mob_attack")
            }
            Who::Mob(id) => self.mob_hits_mob(id, amount, source),
        };
        if self.combat.record_golem_hit {
            self.combat.hit_landed = hurt;
        }
        if hurt {
            let resistance = match target {
                Who::Player => self.player.as_mut().map_or(0.0, |p| {
                    p.attribute("minecraft:knockback_resistance").unwrap_or(0.0)
                }),
                Who::Mob(id) => self.mobs.iter().find(|m| m.id == id).map_or(0.0, |m| {
                    crate::game::lan_attributes::mob_knockback_resistance(m)
                }),
            };
            let up = f64::from(0.4f32) * (1.0 - resistance).max(0.0);
            match target {
                Who::Player => {
                    if let Some(p) = self.player.as_mut() {
                        p.velocity.y += up;
                    }
                }
                Who::Mob(id) => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                        m.velocity.y += up;
                    }
                }
            }
            if let Who::Mob(id) = target {
                self.mob_post_attack(id, source.attacker, None, Some("minecraft:mob_attack"));
            }
        }
    }

    pub(super) fn mob_self_damage(&mut self, mob: u32, kind: DamageKind, amount: f32) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            m.damage(
                crate::game::entity::damage_level_of!(self, scoped),
                amount,
                horizon_client::mobs::Damage::of(kind),
            );
        }
    }

    pub(super) fn apply_event_knockback(
        &mut self,
        target: Who,
        power: f64,
        x: f64,
        z: f64,
        source: Damage,
        apply_blocking: Option<f32>,
    ) {
        match target {
            // Ram knockback checks blocking independently of the hurt call.
            Who::Player => self.mob_pushes_player(power, x, z, source, apply_blocking),
            Who::Mob(id) => {
                let attack = self.attack_of_who(source.attacker);
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                    let level = crate::game::entity::damage_level_of!(self, &attack);
                    m.knockback(level, power, x, z, &source, 0.0);
                }
            }
        }
    }

    // `LivingEntity.causeExtraKnockback`, from `Mob.doHurtTarget`'s
    // `if (wasHurt)`: a blow a shield took whole, or one the hurt
    // cooldown refused, neither pushes nor slows the attacker.
    pub(super) fn apply_knockback_if_hit(
        &mut self,
        attacker: u32,
        target: Who,
        power: f64,
        x: f64,
        z: f64,
        source: Damage,
    ) -> Result<()> {
        if self.combat.hit_landed {
            self.handle_mob_events(vec![MobEvent::Knockback {
                target,
                power,
                x,
                z,
                source,
                apply_blocking: None,
            }])?;
            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == attacker) {
                m.velocity = Vec3::new(m.velocity.x * 0.6, m.velocity.y, m.velocity.z * 0.6);
            }
        }
        Ok(())
    }

    pub(super) fn record_exploding_mob(
        &mut self,
        mob: u32,
        charged: bool,
        name: horizon_client::text::Text,
        in_water: bool,
        kind: String,
        bounds: Aabb,
    ) {
        self.combat.explosion_source = Some(mob);
        self.combat.explosion_source_bounds = Some(bounds);
        self.combat.explosion_in_water = in_water;
        // The creeper causes the blast's damage, but it is out of
        // the mob list already: its name comes with the event.
        self.combat.exploded.push((mob, name));
        self.combat.exploded_kinds.push((mob, kind));
        if charged {
            self.combat.charged_exploders.push(mob);
        }
    }

    pub(super) fn explode_from_mob_event(
        &mut self,
        at: [f64; 3],
        radius: f32,
        species: Species,
        silent: bool,
    ) -> Result<()> {
        // The exploding mob causes the damage (Creeper.explodeCreeper).
        let noted = self.combat.explosion_source.is_some();
        let source_mob = self.combat.explosion_source.or_else(|| {
            self.mobs
                .iter()
                .filter(|m| (m.position.x - at[0]).powi(2) + (m.position.z - at[2]).powi(2) < 1.0)
                .map(|m| m.id)
                .next()
        });
        self.combat.explosion_source = source_mob;
        self.combat.explosion_source_named = noted;
        let portal_proof = species == Species::SulfurCube
            && source_mob.is_some_and(|id| {
                self.portals
                    .level
                    .entities
                    .get(&id)
                    .is_some_and(|p| p.cooldown > 0)
            });
        self.combat.explosion_cause = match species {
            Species::Creeper => Some("minecraft:creeper"),
            Species::Wither => Some("minecraft:wither"),
            Species::SulfurCube => Some("minecraft:sulfur_cube"),
            _ => None,
        }
        .map(|kind| horizon_client::advancements::EntityView {
            kind: kind.into(),
            position: at,
            ..Default::default()
        });
        // Only a creeper or a wither empties the hives it blows up.
        // The creeper is already gone from the list, so the event
        // carries its kind. A sulfur cube's blast is TNT's.
        let mut source = crate::game::explosion::ExplosionSource::default().with_silence(silent);
        // `level.explode(this, ...)`: the mob is the explode event's source.
        if let Some(id) = source_mob {
            // The bounds its `ExplosionSource` carried (the mob
            // itself may be out of the list by now); a source
            // found among the mobs still standing lends its own.
            let source_bounds = self
                .combat
                .explosion_source_bounds
                .take()
                .or_else(|| self.mobs.iter().find(|m| m.id == id).map(|m| m.bounds()));
            source = source.with_event(crate::game::sculk::BlastEventSource {
                exploding: noted,
                source_bounds,
                ..crate::game::sculk::BlastEventSource::of(
                    horizon_client_core::who::EventSource::Mob(id),
                )
            });
        }
        if let Some(id) = source_mob
            && matches!(species, Species::Creeper | Species::Wither)
        {
            let kind = match species {
                Species::Creeper => "minecraft:creeper",
                _ => "minecraft:wither",
            };
            source = source.with_entity(id, kind);
        }
        let result = match species {
            Species::Creeper | Species::Wither => {
                self.with_hive_emptying_blast(|g| g.explode(source_mob, at, radius, source))
            }
            Species::SulfurCube => self.explode_sulfur_cube(
                source_mob,
                at,
                radius,
                source.with_portal_proof(portal_proof),
            ),
            _ => self.explode(source_mob, at, radius, source),
        };
        self.combat.explosion_source = None;
        self.combat.explosion_source_bounds = None;
        self.combat.explosion_source_named = false;
        self.combat.explosion_in_water = false;
        self.combat.explosion_cause = None;
        result
    }

    // CaveSpider, Husk and WitherSkeleton.doHurtTarget: the
    // effect sits inside the branch where the hit landed, and
    // `LivingEntity.addEffect` takes a mob as well as a player.
    pub(super) fn mob_melee_target(
        &mut self,
        target: u32,
        amount: f32,
        source: Damage,
        motion: Option<(f64, bool)>,
    ) {
        // `Mob.doHurtTarget`: the held weapon's damage effects
        // and attack bonus run over the base amount first.
        let (amount, source) = self.mob_weapon_damage_for_mob(source, target, amount, motion);
        self.combat.hit_landed = self.mob_attacks_mob(target, amount, source);
    }

    fn cube_strike_sound(&mut self, cube: u32) -> Result<()> {
        // AbstractCubeMob.dealDamage: the attack sound (and its
        // two pitch draws, made even for a silent cube, whose
        // Entity.playSound is then skipped) only follows a hit
        // that landed.
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == cube) {
            let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
            let at = m.center();
            if !m.silent {
                self.handle_mob_events(vec![MobEvent::Sound(
                    "entity.slime.attack",
                    at,
                    1.0,
                    pitch,
                )])?;
            }
        }
        Ok(())
    }

    pub(super) fn cube_strike_player(
        &mut self,
        cube: u32,
        amount: f32,
        from: [f64; 3],
    ) -> Result<()> {
        // AbstractCubeMob.dealDamage runs doPostAttackEffects.
        self.combat.post_attack = true;
        if self.hurt_player_from(
            amount,
            Some(from),
            "minecraft:mob_attack",
            Some(Some(cube)),
            false,
        ) {
            self.cube_strike_sound(cube)?;
        }
        Ok(())
    }

    pub(super) fn cube_strike_mob(
        &mut self,
        cube: u32,
        target: u32,
        amount: f32,
        source: Damage,
    ) -> Result<()> {
        if self.mob_hits_mob(target, amount, source) {
            self.cube_strike_sound(cube)?;
            self.mob_post_attack(
                target,
                source.attacker,
                None,
                Some(crate::game::creatures::damage_type(source.kind, false)),
            );
        }
        Ok(())
    }

    pub(super) fn sonic_boom_strike(
        &mut self,
        target: Who,
        attacker: u32,
        from: [f64; 3],
        direction: [f64; 3],
    ) -> Result<()> {
        // SonicBoom: the push only follows a hit that landed, scaled
        // by the target's KNOCKBACK_RESISTANCE.
        let (hurt, resistance) = match target {
            Who::Player => {
                let hurt = self.mob_hits_player(10.0, from, "minecraft:sonic_boom");
                let resistance = self.player.as_mut().map_or(0.0, |p| {
                    p.attribute("minecraft:knockback_resistance").unwrap_or(0.0)
                });
                (hurt, resistance)
            }
            Who::Mob(id) => {
                let source = Damage {
                    kind: DamageKind::SonicBoom,
                    attacker: Some(Who::Mob(attacker)),
                    from: Some(from),
                    attacker_species: Some(Species::Warden),
                    direct: true,
                    direct_on_fire: false,
                };
                let hurt = self.mob_hits_mob(id, 10.0, source);
                let resistance = self
                    .mobs
                    .iter()
                    .find(|m| m.id == id)
                    .map_or(0.0, crate::game::lan_attributes::mob_knockback_resistance);
                (hurt, resistance)
            }
        };
        if hurt {
            let horizontal = 2.5 * (1.0 - resistance);
            let vertical = 0.5 * (1.0 - resistance);
            let velocity = [
                direction[0] * horizontal,
                direction[1] * vertical,
                direction[2] * horizontal,
            ];
            self.handle_mob_events(vec![MobEvent::Push { target, velocity }])?;
        }
        Ok(())
    }

    pub(super) fn restore_missed_mace_impulse(
        &mut self,
        attacker: u32,
        impact: [f64; 3],
        fall_velocity_y: f64,
        prev_impulse: Option<[f64; 3]>,
        prev_grace: i32,
    ) {
        // The blow did not land: `hurtEnemy` never ran in
        // vanilla, so the fall stop the tick applied at blow
        // time comes back — the impulse context found before
        // the blow (an earlier one this blow reused survives),
        // and the fall-speed delta the stop removed, while the
        // mob is still airborne (a landing this tick already
        // ended the fall; its context is not resurrected).
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == attacker) {
            m.restore_impulse(
                Vec3::new(impact[0], impact[1], impact[2]),
                prev_impulse.map(|at| Vec3::new(at[0], at[1], at[2])),
                prev_grace,
            );
            if !m.on_ground {
                m.velocity.y += fall_velocity_y - f64::from(0.01f32);
            }
        }
    }
}
