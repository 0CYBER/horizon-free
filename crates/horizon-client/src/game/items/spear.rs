//! Spears (`KineticWeapon`): holding the use button charges the spear, and
//! from `delay_ticks` on every living entity along the view that the
//! player's speed allows is stabbed: the damage grows with the speed
//! relative to the target, the knockback and the dismount need the
//! attacker's own speed, and each condition runs out after its time
//! (`Item.use`, `ItemStack.onUseTick`, `KineticWeapon.damageEntities`,
//! `Player.stabAttack`). The hit's feedback (`onKineticHit`) reaches the
//! players around as entity event 2. A left click jabs instead
//! (`PiercingWeapon.attack`), which Lunge turns into a dash.
use super::{Game, lan_vehicles::ridden_known_movement, view_vector};
pub(super) use horizon_client::spear::hits_in_reach;
use horizon_client::{
    collisions::SceneCollisions,
    first_person::Hand,
    items::ItemStack,
    mobs::{Damage, Mob, equine, riders::RidingQuery},
    spear::{HIT_FEEDBACK_TICKS, Kinetic},
};
use horizon_core::{
    geometry::{Aabb, Vec3, traverse_blocks},
    position::BlockPos,
};

/// The key of this window's own player in `Game::kinetic_feedback`.
pub(super) const OWN: i32 = i32::MIN;

/// `Entity.getRootVehicle` of the entity `own_id` riding `vehicle`, over
/// the game's mobs: the bottom of its stack (itself when it rides nothing,
/// the vehicle itself when no mob in the level is it — a boat, a player).
fn root_vehicle_of(mobs: &[Mob], own_id: u32, vehicle: Option<u32>) -> u32 {
    mobs.riding_root(own_id, vehicle)
}

/// `Entity.isPassengerOfSameVehicle`: whether the two entities, each given
/// by its id and the vehicle it rides, share a root vehicle. The last rule
/// of `PiercingWeapon.canHitEntity`, for mob and player targets alike.
pub(super) fn shares_root_vehicle(
    mobs: &[Mob],
    a: (u32, Option<u32>),
    b: (u32, Option<u32>),
) -> bool {
    root_vehicle_of(mobs, a.0, a.1) == root_vehicle_of(mobs, b.0, b.1)
}

/// What a stab reaches along the view: a mob (its index in `mobs`), another
/// player (its index in `stab_players`), a redirectable projectile (its
/// index in `creatures.projectiles`), an End crystal (its entity id), or
/// a part of the Ender Dragon (its id in `special_targets`).
#[derive(Clone, Copy)]
enum Target {
    Mob(usize),
    Player(usize),
    Projectile(usize),
    Crystal(u32),
    DragonPart(u32),
}

impl Game<'_> {
    /// `Item.use` of a kinetic weapon: `startUsingItem` (which starts with
    /// a new `recentKineticEnemies` for a stack carrying one), and
    /// `KineticWeapon.makeSound` at the user.
    pub(super) fn use_spear(&mut self, stack: &ItemStack) -> bool {
        let Some(kinetic) = Kinetic::of(&stack.item) else {
            return false;
        };
        if self.start_using_item() {
            let actor = self.lan_acting;
            self.stabbed.retain(|(who, _), _| *who != actor);
            self.stabbed_projectiles.retain(|(who, _)| *who != actor);
            self.stabbed_crystals.retain(|(who, _)| *who != actor);
            if let Some(p) = &self.player {
                let at = [p.position.x, p.position.y, p.position.z];
                self.audio.play(kinetic.sound, Some(at), 1.0, 1.0);
            }
        }
        true
    }

    /// `ServerPlayer.getKnownMovement` of the acting player: what their client
    /// moved. A guest's comes with its moves, and while it rides, with its
    /// mount's (`handleMoveVehicle` → `handlePlayerKnownMovement`): a rider
    /// sends no position of its own, so a charge on horseback carries the
    /// horse's speed. A passenger that is not at the reins takes the move of
    /// the one that is (`Entity.getKnownSpeed`), and a ride vanilla hands no
    /// player the reins of takes the vehicle's own move of the tick, its
    /// `lastKnownSpeed`: a mount nobody saddled, a pig or a strider whose
    /// rider holds no stick, anything else `/ride` puts a player on — the mobs
    /// `Game::mob_speed` reads. A vehicle `self.mobs` does not hold (a boat, a
    /// minecart) keeps no such source here yet: `ridden_known_movement` says
    /// which cases that leaves. The window's own player follows its mount
    /// instead (`positionRider`).
    pub(super) fn known_player_movement(&self) -> Vec3 {
        if let (Some(conn), Some(vehicle), Some(host)) =
            (self.lan_acting, self.riding, self.lan.as_ref())
        {
            // `Entity.getKnownSpeed`: without a controlling player, the mob's
            // own move applies to every passenger. Check that before treating
            // the first guest's client movement as the vehicle's movement.
            if let Some(i) = self.mobs.iter().position(|m| m.id == vehicle)
                && !equine::controlled(&self.mobs[i])
            {
                return self.mob_speed(i).scale(1.0 / 20.0);
            }
            if let Some(movement) = ridden_known_movement(&host.hub.guests, conn, vehicle) {
                return movement;
            }
        }
        if self.lan_acting.is_some() {
            return self.known_movement;
        }
        self.player
            .as_ref()
            .map_or(Vec3::ZERO, |p| p.position.subtract(self.previous_position))
    }

    /// `Entity.getKnownSpeed` of the mob at `index`, per second: its root
    /// vehicle's (`KineticWeapon.getMotion`).
    fn mob_speed(&self, index: usize) -> Vec3 {
        let mut mob = &self.mobs[index];
        while let Some(vehicle) = mob
            .extra
            .mount
            .and_then(|v| self.mobs.iter().find(|m| m.id == v))
        {
            mob = vehicle;
        }
        mob.position.subtract(mob.previous).scale(20.0)
    }

    /// `Level.clip` with COLLIDER shapes and no fluids: where the segment
    /// first meets a block, if it does (tall grass lets a stab through).
    fn clip_collider(&self, from: Vec3, to: Vec3) -> Option<Vec3> {
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        traverse_blocks(from, to, 512, |p: BlockPos| {
            let state = self.world.block(p.x, p.y, p.z);
            if self.res.facts().is_air(state) {
                return None;
            }
            let shape = self
                .collision
                .collision_shape(&mut scene, state, [p.x, p.y, p.z])
                .ok()?;
            shape.clip(from, to, p).map(|hit| hit.location)
        })
        .ok()
        .flatten()
    }

    /// The boxes of the mobs a spear can hit: alive, not invulnerable to a
    /// piercing weapon, and not sharing the acting player's root vehicle
    /// (`PiercingWeapon.canHitEntity`'s `isPassengerOfSameVehicle`: the
    /// vehicle ridden and every stack on it), with their index.
    pub(super) fn hittable_mob_boxes(&self) -> Vec<(usize, Aabb)> {
        let own = self.player.as_ref().map_or(0, |p| p.entity_id as u32);
        (self.mobs.iter().enumerate())
            .filter(|(_, m)| {
                m.alive()
                    && !m.removed
                    && !m.is_invulnerable()
                    && !shares_root_vehicle(&self.mobs, (own, self.riding), (m.id, m.extra.mount))
            })
            .map(|(i, m)| (i, m.bounds()))
            .collect()
    }

    /// `ProjectileUtil.getHitEntitiesAlong` with `LivingEntity.getAttackRangeWith(stack)`
    /// (`KineticWeapon.damageEntities`, `PiercingWeapon.attack`): the `attack_range`
    /// of the stack stabbed with — a component patch on the spear replaces the
    /// builtin reach, and one removed (`!minecraft:attack_range`) falls back to
    /// `AttackRange.defaultFor` (0 to the entity interaction range, no margin).
    /// The mobs, the other players, redirectable projectiles, End crystals and the Ender
    /// Dragon's parts along the view (`PiercingWeapon.canHitEntity` over every
    /// entity). The parts come after all other targets, as in `Level.getEntities`.
    fn stab_targets(
        &self,
        stack: &ItemStack,
        eye: Vec3,
        look: Vec3,
        movement: Vec3,
    ) -> Vec<Target> {
        let reach = self
            .attack_range_component(stack)
            .map(|range| super::hand::attack_reach(&range, self.creative))
            .unwrap_or((0.0, self.entity_interaction_range() as f32, 0.0));
        let clip = |from, to| self.clip_collider(from, to);
        let mobs = self.mobs.len();
        let players = self.stab_players.len();
        let mut boxes = self.hittable_mob_boxes();
        boxes.extend((self.stab_players.iter().enumerate()).map(|(k, p)| (mobs + k, p.bounds)));
        let redirectables = self.redirectable_types();
        boxes.extend(
            (self.creatures.projectiles.iter().enumerate())
                .filter(|(_, p)| super::deflect::redirectable_in(p, &redirectables))
                .map(|(i, p)| (mobs + players + i, p.bounds())),
        );
        // Each box is tested on its own (`hits_in_reach`), so the parts change
        // nothing for the targets before them.
        let projectiles = self.creatures.projectiles.len();
        let crystals = mobs + players + projectiles;
        boxes.extend(
            self.crystals
                .iter()
                .enumerate()
                .filter(|(_, c)| !c.invulnerable)
                .map(|(i, c)| (crystals + i, self.client_crystal_bounds(c))),
        );
        let first_part = crystals + self.crystals.len();
        let parts = self.stabbable_dragon_parts();
        boxes.extend((parts.iter().enumerate()).map(|(k, part)| (first_part + k, part.1)));
        hits_in_reach(&boxes, eye, look, movement, reach, clip)
            .into_iter()
            .map(|(i, _)| {
                if i < mobs {
                    Target::Mob(i)
                } else if i < mobs + players {
                    Target::Player(i - mobs)
                } else if i < crystals {
                    Target::Projectile(i - mobs - players)
                } else if i < first_part {
                    Target::Crystal(self.crystals[i - crystals].id)
                } else {
                    Target::DragonPart(parts[i - first_part].0)
                }
            })
            .collect()
    }

    /// `Player.stabAttack`'s scaling of a stab's damage: unless the weapon
    /// is in the hand being used, the base damage takes
    /// `baseDamageScaleFactor` and the magic boost the attack strength.
    /// `hand` is the spear's hand (the main hand for a jab, the used hand
    /// for a charge).
    pub(super) fn stab_scales(&self, hand: Hand) -> bool {
        super::item_use::hand_of(self.using) != Some(hand)
    }

    /// The base damage and the magic boost of a stab with `hand`, scaled by the
    /// attack strength when `stab_scales` says so.
    pub(super) fn scaled_stab(&self, base: f32, magic_boost: f32, hand: Hand) -> (f32, f32) {
        if self.stab_scales(hand) {
            let scale = self.attack_strength_scale();
            (base * (0.2 + scale * scale * 0.8), magic_boost * scale)
        } else {
            (base, magic_boost)
        }
    }

    /// `KineticWeapon.damageEntities`: one tick of the spear in use, `ticks`
    /// ticks into the use.
    pub(super) fn spear_tick(&mut self, stack: &ItemStack, ticks: u32) {
        let Some(kinetic) = Kinetic::of(&stack.item) else {
            return;
        };
        let used = ticks as i32 - kinetic.delay_ticks;
        let (Some(eye), Some(_)) = (
            self.eye_position(),
            self.player.as_ref().map(|p| p.position),
        ) else {
            return;
        };
        if used < 0 || self.spectator() {
            return;
        }
        let eye = Vec3::new(eye[0], eye[1], eye[2]);
        let look = view_vector(self.yaw, self.pitch);
        let look = Vec3::new(look[0], look[1], look[2]);
        let movement = self.known_player_movement();
        let attacker_speed = look.dot(movement.scale(20.0));
        let now = self.world.game_time;
        let actor = self.lan_acting;
        // `KineticWeapon.damageEntities` stabs with the used hand's slot.
        let used_hand = super::item_use::hand_of(self.using).unwrap_or(Hand::Main);
        let mut affected = false;
        let mut on_players = Vec::new();
        let mut dragons = Vec::new();
        for target in self.stab_targets(stack, eye, look, movement) {
            let (entity, target_motion) = match target {
                Target::Mob(i) => (self.mobs[i].id, self.mob_speed(i)),
                Target::Player(k) => {
                    let p = &self.stab_players[k];
                    (p.entity_id as u32, p.movement.scale(20.0))
                }
                Target::Projectile(i) => {
                    let p = &self.creatures.projectiles[i];
                    (p.id, p.velocity.scale(20.0))
                }
                Target::Crystal(id) => (id, Vec3::ZERO),
                // `otherEntity = dragonPart.parentMob`: the charge stabs the
                // dragon itself, once however many of its parts it meets.
                Target::DragonPart(part) => {
                    let Some((dragon, _)) = self.hit_dragon_part(part) else {
                        continue;
                    };
                    if dragons.contains(&dragon.id) {
                        continue;
                    }
                    dragons.push(dragon.id);
                    let moved = dragon.position.subtract(dragon.previous);
                    (dragon.id, moved.scale(20.0))
                }
            };
            let key = (actor, entity);
            let recent = self
                .stabbed
                .get(&key)
                .is_some_and(|&t| now - t < i64::from(kinetic.contact_cooldown_ticks));
            if recent {
                continue;
            }
            let target_speed = look.dot(target_motion);
            let relative = (attacker_speed - target_speed).max(0.0);
            // An entity factor of 1 for a player.
            let dismounts = kinetic.dismount.test(used, attacker_speed, relative, 1.0);
            let pushes = kinetic.knockback.test(used, attacker_speed, relative, 1.0);
            let damages = kinetic.damage.test(used, attacker_speed, relative, 1.0);
            if dismounts || pushes || damages {
                // `KineticWeapon.damageEntities`: the attack damage attribute's
                // base value (`getAttributeBaseValue`, 1 by default) and the speed.
                let base = self.player_attribute_base("minecraft:attack_damage", 1.0) as f32;
                let amount =
                    base + (relative * f64::from(kinetic.damage_multiplier)).floor() as f32;
                match target {
                    Target::Mob(i) => {
                        if self.stab_mob(i, amount, damages, pushes, dismounts, used_hand) {
                            self.stabbed.insert(key, now);
                            affected = true;
                        }
                    }
                    Target::Player(k) => {
                        if let Some(stab) =
                            self.queue_player_stab(k, amount, damages, pushes, dismounts, used_hand)
                        {
                            self.stabbed.insert(key, now);
                            on_players.push(stab);
                        }
                    }
                    Target::Projectile(i) => {
                        self.stabbed.insert(key, now);
                        self.stabbed_projectiles.insert(key);
                        affected |= self.stab_projectile(i, pushes);
                    }
                    Target::Crystal(id) => {
                        if self.stab_crystal(id, amount, damages, pushes, used_hand) {
                            self.stabbed.insert(key, now);
                            self.stabbed_crystals.insert(key);
                            affected = true;
                        }
                    }
                    Target::DragonPart(_) => {
                        if self.stab_dragon(entity, amount, damages, pushes, used_hand) {
                            self.stabbed.insert(key, now);
                            affected = true;
                        }
                    }
                }
            }
            // A contact whose speed meets no condition is no stab: it
            // does not start the contact cooldown, so the same target
            // can still be charged a tick later at full speed (#21285).
            // On horseback the first contact is the accelerating mount's,
            // and marking it let the rider gallop past undamaged.
        }
        if affected {
            self.spear_hit_feedback(&kinetic);
        }
        self.keep_player_stabs(kinetic, true, affected, on_players);
    }

    /// What follows a charge tick that affected an entity:
    /// `Level.broadcastEntityEvent(player, 2)`, felt by the player too, and
    /// SPEAR_MOBS_TRIGGER with the living entities stabbed in this use.
    pub(super) fn spear_hit_feedback(&mut self, kinetic: &Kinetic) {
        let Some(feet) = self.player.as_ref().map(|p| p.position) else {
            return;
        };
        let actor = self.lan_acting;
        if self.audio.capture.is_some() {
            self.hub_outbox.kinetic_hits.push(actor);
        }
        let who = actor.map_or(OWN, |conn| conn as i32);
        self.kinetic_hit_feedback(who, kinetic, [feet.x, feet.y, feet.z]);
        self.trigger_spear_mobs(self.living_stabbed_count(actor));
    }

    /// `LivingEntity.stabbedEntities(e -> e instanceof LivingEntity)` of
    /// this use by `actor`: exclude projectiles and crystals (the
    /// cooldown remembers those too, but the spear_mobs trigger does not
    /// count them).
    pub(super) fn living_stabbed_count(&self, actor: Option<u32>) -> usize {
        self.stabbed
            .keys()
            .filter(|key| {
                key.0 == actor
                    && !self.stabbed_projectiles.contains(key)
                    && !self.stabbed_crystals.contains(key)
            })
            .count()
    }

    /// `Player.stabAttack` on the projectile at `index`, with
    /// `dealsKnockback` as `pushes`: a redirectable projectile turns along
    /// the view (`deflectProjectile`) and the stab is spent on it alone. One
    /// that refuses the turn (a wind charge in its first five ticks) takes
    /// `causeExtraKnockback`'s pushes instead — but a wind charge's
    /// `push` is empty, so its motion is unchanged (the attacker's own
    /// slowdown with each push still runs), and the stab's tail still
    /// runs: with no living target there is no wear, stats or damage
    /// indicator (`itemAttackInteraction`/`damageStatsAndHearts` are
    /// living-gated), but `setLastHurtMob`'s clear and the exhaustion
    /// land. True when it was affected.
    pub(super) fn stab_projectile(&mut self, index: usize, deals_knockback: bool) -> bool {
        if !deals_knockback {
            return false;
        }
        if self.redirectable_projectile(&self.creatures.projectiles[index])
            && self.turn_projectile(index)
        {
            // `deflectProjectile`'s no-damage sound, at the attacker.
            let from = self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]);
            self.audio
                .play("minecraft:entity.player.attack.nodamage", from, 1.0, 1.0);
            return true;
        }
        let kind = self.creatures.projectiles[index].entity_type();
        // causeExtraKnockback twice, as stabAttack calls it: 0.4, then the
        // weapon's Knockback. A non-living target is pushed, not knocked
        // back — except a wind charge, whose `push` does nothing.
        let wind_charge = matches!(
            self.creatures.projectiles[index].kind,
            horizon_client::projectiles::ProjectileKind::WindCharge
                | horizon_client::projectiles::ProjectileKind::BreezeWindCharge
        );
        let victim = self.creatures.projectiles[index].position;
        let (strength, _) = self.extra_knockback(kind, Some([victim.x, victim.y, victim.z]), 0.0);
        let (xd, zd) = self.extra_knockback_direction();
        for amount in [0.4f32, strength] {
            if amount > 0.0 {
                if !wind_charge {
                    let push = Vec3::new(-xd * f64::from(amount), 0.1, -zd * f64::from(amount));
                    self.creatures.projectiles.update(index, |p| {
                        p.velocity = p.velocity.add_vector(push);
                        p.needs_sync = true;
                    });
                }
                self.special_attack_slowdown(amount);
            }
        }
        // The stabAttack tail on the dealsKnockback path: `setLastHurtMob`
        // nulls the last hurt mob for a non-living target, then the
        // exhaustion.
        self.combat.last_hurt_mob = None;
        if let Some(p) = self.player.as_mut()
            && !self.creative
        {
            p.cause_food_exhaustion(0.1);
        }
        true
    }

    /// A crystal can explode and take another target with it. Resolve its
    /// current index from the entity id just before applying the hit.
    fn stab_crystal(&mut self, id: u32, base: f32, damage: bool, push: bool, hand: Hand) -> bool {
        const KIND: &str = "minecraft:end_crystal";
        let Some(pos) = self
            .crystals
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.position)
        else {
            return false;
        };
        let at = [pos.x, pos.y, pos.z];
        let mut canceled = false;
        self.native_attack_entity(self.dim.id(), id as i32, KIND, at, &mut canceled);
        if canceled || self.player.is_none() {
            return false;
        }
        // A discarded crystal's row can survive until the removal sweep.
        if self
            .persist
            .removals
            .contains(&super::commands::Target::Crystal(id))
        {
            return false;
        }
        let magic = self.enchant_damage_bonus(KIND, None);
        let (base, magic) = self.scaled_stab(base, magic, hand);
        let weapon = self.held().cloned();
        let Some(i) = self.crystals.iter().position(|c| c.id == id) else {
            return false;
        };
        let hurt = damage
            && matches!(
                self.hit_special(
                    super::dragon::CRYSTAL_IDS + i as u32,
                    base + magic,
                    true,
                    horizon_client::mobs::DamageKind::Spear,
                    None
                ),
                super::dragon::Hurt::Landed { .. }
            );
        if push {
            self.special_attack_slowdown(0.4);
            let strength = self.extra_knockback(KIND, Some(at), 0.0).0;
            self.special_attack_slowdown(strength);
        } else if !hurt {
            return false;
        }
        if magic > 0.0 {
            self.critical_hit(self.lan_acting, id as i32, at, 2.0, 2.0, true);
        }
        self.set_player_hurt_target(None);
        if hurt && let Some(stack) = weapon {
            self.dispatch_weapon_post_attack(
                &stack,
                self.own_entity_id() as u32,
                "minecraft:player",
                id,
                KIND,
                Some(at),
                "minecraft:spear",
                None,
            );
            self.post_attack_bursts(
                &stack,
                KIND,
                Some(at),
                Some("minecraft:player"),
                "minecraft:player",
            );
        }
        if !self.creative {
            self.special_attack_exhaustion();
        }
        true
    }

    /// `Player.stabAttack` on the mob at `index`: whether it was affected.
    pub(super) fn stab_mob(
        &mut self,
        index: usize,
        base_damage: f32,
        deals_damage: bool,
        deals_knockback: bool,
        dismounts: bool,
        hand: Hand,
    ) -> bool {
        let kind = format!(
            "minecraft:{}",
            self.mobs[index].kind.id.trim_start_matches("minecraft:")
        );
        let id = self.mobs[index].id;
        let at = self.mobs[index].position;
        let dimension = self.dim.id();
        let mut canceled = false;
        self.native_attack_entity(
            dimension,
            id as i32,
            &kind,
            [at.x, at.y, at.z],
            &mut canceled,
        );
        if canceled {
            return false;
        }
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        let attack = self.attack_of(p.entity_id);
        let from = [p.position.x, p.position.y, p.position.z];
        // The enchantments' share, scaled by the attack strength unless the
        // weapon is the item in use (`getUsedItemHand`'s slot is `hand`).
        let magic_boost = self.enchant_damage_bonus(&kind, Some(id));
        let (base_damage, magic_boost) = self.scaled_stab(base_damage, magic_boost, hand);
        let total = if deals_damage {
            base_damage + magic_boost
        } else {
            0.0
        };
        let old_health = self.mobs[index].health;
        let hurt = deals_damage && self.hurt_by_player(index, total, Damage::spear(from));
        if hurt && old_health > 0.0 && !self.mobs[index].alive() {
            self.native_kill_event(index);
        }
        // causeExtraKnockback twice: a push of 0.4, then the weapon's
        // Knockback, each followed by the attacker's own 0.6 horizontal
        // slowdown and sprint stop.
        if deals_knockback {
            let (xd, zd) = self.extra_knockback_direction();
            let source = Damage::spear(from);
            let level = crate::game::entity::damage_level_of!(self, &attack);
            self.mobs[index].knockback_full(level, 0.4, xd, zd, &source, total, false);
            self.special_attack_slowdown(0.4);
            let victim = self.mobs[index].position;
            let (strength, _) =
                self.extra_knockback(&kind, Some([victim.x, victim.y, victim.z]), 0.0);
            if strength > 0.0 {
                let level = crate::game::entity::damage_level_of!(self, &attack);
                self.mobs[index].knockback_full(
                    level,
                    f64::from(strength),
                    xd,
                    zd,
                    &source,
                    total,
                    true,
                );
                self.special_attack_slowdown(strength);
            }
        }
        // `Player.stabAttack`: `!target.is(CANNOT_BE_DISMOUNTED_BY_ITEM_USAGE)`.
        let dismounted = dismounts
            && !self.mobs[index]
                .kind
                .flags
                .cannot_be_dismounted_by_item_usage
            && self.mobs[index].extra.mount.is_some();
        if dismounted {
            self.dismount_mob(id);
        }
        if !hurt && !deals_knockback && !dismounted {
            return false;
        }
        let mob = &self.mobs[index];
        let feet = [mob.position.x, mob.position.y, mob.position.z];
        let (width, height, _) = mob.dims();
        // attackVisualEffects: no attack sound, the enchantments' magic crit.
        if magic_boost > 0.0 {
            self.critical_hit(self.lan_acting, id as i32, feet, width, height, true);
        }
        self.set_player_hurt_target(Some(id));
        // itemAttackInteraction: hurtEnemy (statistic, wear), and the
        // post-attack enchantments when the target was hurt.
        if let Some(stack) = self.held().cloned() {
            self.native_hurt_enemy_event(&stack, index);
            self.award_stat("used", &stack.item, 1);
            if hurt {
                self.post_attack(index, Some(&stack), "minecraft:spear");
            }
            self.weapon_wear(&stack);
        }
        // damageStatsAndHearts.
        let actual = old_health - self.mobs[index].health;
        self.damage_stats_and_hearts(actual, feet, height);
        if hurt {
            self.remember_mob_player_credit(id);
        }
        if let Some(p) = self.player.as_mut()
            && !self.creative
        {
            p.cause_food_exhaustion(0.1);
        }
        true
    }

    /// `Player.damageStatsAndHearts`: the damage dealt statistic, and the
    /// damage indicator particles over a target that lost more than 2 health
    /// (`feet` and `height`: the target's).
    pub(super) fn damage_stats_and_hearts(&mut self, actual: f32, feet: [f64; 3], height: f64) {
        self.award_custom_stat("damage_dealt", (actual * 10.0).round() as i32);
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
            // The players a server serves are sent them too (the window of the server thread).
            self.lan_send_particles(super::lan_particles::QueuedParticle {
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
    }

    /// `Player.cannotAttackWithItem` for the held item: it needs its
    /// `minimum_attack_charge` (1 for a spear, none for most items), counting
    /// `tolerance` ticks more than the `ticker` ticks charged.
    pub(super) fn cannot_attack_with_item(&self, ticker: i32, tolerance: i32) -> bool {
        use horizon_client::attack_strength::{needed_charge, too_early};
        let Some(stack) = self.held() else {
            return false;
        };
        let needed = needed_charge(&self.pack.item_renderer.models, stack);
        too_early(needed, ticker + tolerance, self.main_hand_attack_speed())
    }

    /// `PiercingWeapon.attack` of the spear in the main hand, for a left
    /// click: every mob along the view is stabbed, then `postPiercingAttack`
    /// (Lunge), the hit sound and the swing. Gives the sound of the jab
    /// (`makeSound`), which everyone but the user hears from the server.
    pub(super) fn jab(&mut self) -> Option<&'static str> {
        let stack = self.held()?.clone();
        let kinetic = Kinetic::of(&stack.item)?;
        let animation = self.attack_animation();
        let eye = self.eye_position()?;
        let eye = Vec3::new(eye[0], eye[1], eye[2]);
        let look = view_vector(self.yaw, self.pitch);
        let look = Vec3::new(look[0], look[1], look[2]);
        // The attack damage attribute.
        let damage = self.attack_damage();
        let movement = self.known_player_movement();
        let mut hit = false;
        let mut on_players = Vec::new();
        for target in self.stab_targets(&stack, eye, look, movement) {
            match target {
                Target::Mob(i) => hit |= self.stab_mob(i, damage, true, true, false, Hand::Main),
                Target::Player(k) => on_players.extend(self.queue_player_stab(
                    k,
                    damage,
                    true,
                    true,
                    false,
                    Hand::Main,
                )),
                // `PiercingWeapon.attack` stabs with `dealsKnockback` from the
                // spear's piercing component (true for the vanilla spears), so
                // a redirectable projectile turns instead of taking the blow.
                Target::Projectile(i) => hit |= self.stab_projectile(i, true),
                Target::Crystal(id) => hit |= self.stab_crystal(id, damage, true, true, Hand::Main),
                // The jab stabs each part it meets, as `PiercingWeapon.attack` does.
                Target::DragonPart(part) => {
                    hit |= self.stab_dragon_part(part, damage, true, true, Hand::Main);
                }
            }
        }
        // Player.onAttack, then postPiercingAttack.
        self.attack_ticks = 0;
        self.post_piercing_attack();
        if hit {
            self.play_at_feet(kinetic.hit_sound);
        }
        self.keep_player_stabs(kinetic, false, hit, on_players);
        // swingAndResetAttackStrength (ServerPlayer): a swing that starts
        // resets the attack strength.
        let swings = self.swings_started;
        self.swing_hand(Hand::Main, animation);
        if self.swings_started != swings {
            self.reset_attack_strength();
        }
        Some(kinetic.attack_sound)
    }

    /// A sound at the player's feet.
    pub(super) fn play_at_feet(&mut self, sound: &str) {
        if let Some(p) = &self.player {
            let at = [p.position.x, p.position.y, p.position.z];
            self.audio.play(sound, Some(at), 1.0, 1.0);
        }
    }

    /// `LivingEntity.onKineticHit` for `entity`: the hit feels (the spear
    /// moves back, `kinetic_hit_ticks`) and sounds, at most once every ten
    /// ticks.
    pub(super) fn kinetic_hit_feedback(&mut self, entity: i32, kinetic: &Kinetic, at: [f64; 3]) {
        let now = self.world.game_time;
        if self
            .kinetic_feedback
            .get(&entity)
            .is_none_or(|&t| now - t > HIT_FEEDBACK_TICKS)
        {
            self.kinetic_feedback.insert(entity, now);
            self.audio
                .play_unshared(kinetic.hit_sound, Some(at), 1.0, 1.0);
        }
    }

    /// `getTicksSinceLastKineticHitFeedback` of this window's player.
    pub(super) fn kinetic_hit_ticks(&self, partial: f32) -> f32 {
        self.kinetic_feedback
            .get(&OWN)
            .map_or(0.0, |&t| (self.world.game_time - t) as f32 + partial)
    }

    /// `LivingEntity.handleEntityEvent(2)` on a server's client: the
    /// player `id` (this one, or another) was hit by the spear it uses.
    pub(super) fn remote_kinetic_hit(&mut self, id: i32) {
        let own = self.remote.as_ref().is_some_and(|r| r.entity_id == id);
        let (item, at) = if own {
            let item = self
                .using
                .and_then(|(slot, _)| self.stack_in(slot))
                .map(|s| s.item.clone());
            let at = self.player.as_ref().map(|p| p.position);
            (item, at)
        } else {
            let mob = self
                .mobs
                .iter()
                .find(|m| m.id == id as u32 && m.extra.using_item > 0);
            let item = mob.and_then(|m| {
                if m.extra.using_off_hand {
                    horizon_client::mobs::finalize::item(m, horizon_client::mobs::finalize::OFFHAND)
                } else {
                    horizon_client::mobs::finalize::item(
                        m,
                        horizon_client::mobs::finalize::MAINHAND,
                    )
                }
            });
            (item, mob.map(|m| m.position))
        };
        if let (Some(kinetic), Some(at)) = (item.as_deref().and_then(Kinetic::of), at) {
            self.kinetic_hit_feedback(if own { OWN } else { id }, &kinetic, [at.x, at.y, at.z]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::{chunk::Chunk, motion::PlayerMotion};
    use std::sync::Arc;

    /// A base value of an attribute of the player, as `/attribute ... base set` writes it.
    fn set_base(player: &mut PlayerMotion, name: &str, value: f64) {
        let key = player.attributes.key(name).expect("attribute key");
        let handle = player
            .attributes
            .get_instance(Some(key))
            .unwrap()
            .expect("attribute instance");
        player
            .attributes
            .edit(&handle, |v, observer| v.set_base_value(value, observer))
            .unwrap();
    }

    /// A game with the player at (0.5, 64, 0.5), aiming south at a still pig
    /// 2 blocks ahead, an iron spear in hand and in use.
    fn spear_game() -> (Game<'static>, ItemStack) {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES")
                .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
        );
        let settings = crate::game::Settings::default();
        let loaded = crate::game::load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &crate::game::Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = crate::game::Options::parse(std::iter::empty())
            .unwrap()
            .unwrap();
        options.resources = root.clone();
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let res: &'static _ = Box::leak(Box::new(loaded.resources));
        let mut game = Game::new(
            res,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            crate::game::Audio::silent(
                &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
            ),
            None,
        )
        .unwrap();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        // At the player's eye height, so the charge runs almost level with it.
        assert!(game.run_command(
            "summon minecraft:pig 0.5 65.0 2.5 {NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b}"
        ));
        assert_eq!(game.mobs.len(), 1, "the pig was summoned");
        // Aim at the pig's centre, south of the player.
        let center = game.mobs[0].center();
        let eye = game.eye_position().expect("player");
        let (dx, dy, dz) = (center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]);
        game.yaw = (-dx).atan2(dz).to_degrees() as f32;
        game.pitch = (-dy).atan2((dx * dx + dz * dz).sqrt()).to_degrees() as f32;
        let spear = ItemStack::new("minecraft:iron_spear", 1);
        *game.stack_in_mut(0) = Some(spear.clone());
        game.using = Some((0, 0));
        (game, spear)
    }

    /// `KineticWeapon.damageEntities` reads `getAttributeBaseValue(ATTACK_DAMAGE)`
    /// (1 by default): with the base set to 5 and a charge at 5 blocks a second
    /// against a still pig, an iron spear's stab deals 5 + floor(5 * 0.95) = 9.
    #[test]
    #[ignore = "daily"]
    fn a_charging_spear_uses_the_attack_damage_base() {
        let (mut game, spear) = spear_game();
        set_base(
            game.player.as_mut().unwrap(),
            "minecraft:attack_damage",
            5.0,
        );
        // Moving 0.25 blocks a tick along the view: 5 blocks a second.
        game.previous_position = Vec3::new(0.5, 64.0, 0.25);
        assert_eq!(game.hittable_mob_boxes().len(), 1, "the pig can be stabbed");
        // The iron spear's delay is 12 ticks; at the delay the damage condition runs.
        game.spear_tick(&spear, 12);
        assert_eq!(game.mobs[0].health, 1.0, "the pig took the stab's 9 damage");
    }

    /// `PiercingWeapon.canHitEntity` excludes a mob invulnerable to a piercing
    /// weapon — its flag or its window — from both the jab and the charge.
    #[test]
    #[ignore = "daily"]
    fn an_invulnerable_mob_is_no_spear_target() {
        let (mut game, _spear) = spear_game();
        assert_eq!(game.hittable_mob_boxes().len(), 1);
        game.mobs[0].invulnerable_flag = true;
        assert!(game.hittable_mob_boxes().is_empty(), "the flag excludes it");
        game.mobs[0].invulnerable_flag = false;
        game.mobs[0].invulnerable_time = 3;
        assert!(
            game.hittable_mob_boxes().is_empty(),
            "the window excludes it"
        );
        game.mobs[0].invulnerable_time = 0;
        assert_eq!(game.hittable_mob_boxes().len(), 1);
    }

    /// `Player.stabAttack` on a riding mob: a type in
    /// `#cannot_be_dismounted_by_item_usage` keeps its vehicle while the
    /// damage and the knockback still land; a type outside it is dismounted.
    #[test]
    #[ignore = "daily"]
    fn a_players_spear_stab_keeps_an_immune_rider_mounted() {
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.yaw = 0.0;
        for immune in [true, false] {
            let base = game.res.mob_types().get("minecraft:cow").unwrap();
            let mut kind = (**base).clone();
            kind.flags.cannot_be_dismounted_by_item_usage = immune;
            let kind = std::sync::Arc::new(kind);
            let at = Vec3::new(0.5, 64.0, 0.5);
            let vehicle = Mob::new(2, kind.clone(), at, 0.0);
            let mut rider = Mob::new(3, kind, at, 0.0);
            rider.extra.mount = Some(2);
            game.mobs = [vehicle, rider].into_iter().collect();
            let health = game.mobs[1].health;
            let affected = game.stab_mob(1, 2.0, true, true, true, Hand::Main);
            assert!(affected, "immune={immune}");
            assert!(
                game.mobs[1].health < health,
                "the damage lands, immune={immune}"
            );
            let v = game.mobs[1].velocity;
            assert_ne!(
                (v.x, v.y, v.z),
                (0.0, 0.0, 0.0),
                "the knockback lands, immune={immune}"
            );
            assert_eq!(
                game.mobs[1].extra.mount,
                immune.then_some(2),
                "immune={immune}"
            );
        }
    }
}
