//! Mobs using a spear (`KineticWeapon`): `startUsingItem` of the main hand,
//! the stab of every tick of the use (`KineticWeapon.damageEntities`) and
//! what makes a mob use it: `SpearUseGoal` of zombies and zombified piglins,
//! and the fight activity's `SpearApproach`, `SpearAttack` and `SpearRetreat`
//! of piglins.
//! A mob's `using_item` counts the ticks of the use up from 1, which the
//! living entity flags tell the clients (`mob_meta`), so the arm and the
//! spear are drawn charging for them as well.
use super::{
    Damage, DamageKind, Mob, MobEvent, MobWorld, NamedDamage, Species, Who,
    brain::Timed,
    gear,
    goals::{Cx, Goal, LOOK, MOVE, goal_clone, reduced},
    push::root_vehicle,
};
use crate::first_person::SwingAnimation;
use crate::spear::{Kinetic, REACH, hits_in_reach};
use horizon_core::geometry::{Aabb, Vec3, trig::Mth};

#[cfg(test)]
#[path = "swing_tests.rs"]
mod swing_tests;

/// The kinetic weapon in the main hand (`getMainHandItem().get(KINETIC_WEAPON)`).
pub fn main_hand_kinetic(m: &Mob) -> Option<Kinetic> {
    m.extra.main_hand_id().and_then(Kinetic::of)
}

/// Whether `using_item` is a timer that vanilla keeps apart from a use: a
/// piglin with something in its off hand admires it (a memory), and a witch
/// drinks (`Witch.usingTime`, its own `DATA_USING_ITEM`).
pub fn counts_own_timer(m: &Mob) -> bool {
    match m.species() {
        Species::Piglin => m.extra.off_hand_id().is_some(),
        Species::Witch => m.extra.flag,
        _ => false,
    }
}

impl Mob {
    /// `Mob.swingForAttack(hand)`: the animation is the held stack's
    /// `attack_animation` (`ItemStack.getAttackAnimation`, the default for
    /// everything but a spear) and the length its `getModifiedSwingDuration`.
    pub fn swing_for_attack(&mut self, off_hand: bool) {
        let held = if off_hand {
            self.extra.off_hand_id()
        } else {
            self.extra.main_hand_id()
        };
        let animation = held
            .and_then(Kinetic::of)
            .map_or(SwingAnimation::DEFAULT, |kinetic| {
                kinetic.attack_animation()
            });
        self.swing_hand_modified(off_hand, animation);
    }
}

/// `LivingEntity.getSecondsToDisableBlocking`: the `weapon` component of the
/// main hand's stack (a removed one disables nothing), and nothing while the
/// mob uses its off hand (`getWeaponItem() == getActiveItem()`). `Warden`
/// overrides it with a flat 5 seconds.
pub fn seconds_to_disable_blocking(m: &Mob, items: &crate::items::Items) -> f32 {
    if m.species() == Species::Warden {
        return 5.0;
    }
    if is_using_item(m) && m.extra.using_off_hand {
        return 0.0;
    }
    m.extra
        .main_hand_stack()
        .map_or(0.0, |stack| items.weapon_disable_blocking(stack))
}

/// `LivingEntity.isUsingItem`, which an admiring piglin and a drinking witch
/// are not.
pub fn is_using_item(m: &Mob) -> bool {
    m.extra.using_item > 0 && !counts_own_timer(m)
}

/// `LivingEntity.startUsingItem` of a hand, false when it is empty or a use
/// runs: the use of a kinetic weapon starts with a new `recentKineticEnemies`
/// (`update_using_item` stabs with the main hand's).
pub fn start_using_item(m: &mut Mob, off_hand: bool) -> bool {
    let held = if off_hand {
        m.extra.off_hand_id()
    } else {
        m.extra.main_hand_id()
    };
    if held.is_none() || is_using_item(m) {
        return false;
    }
    m.extra.using_item = 1;
    m.extra.using_off_hand = off_hand;
    if !off_hand && main_hand_kinetic(m).is_some() {
        m.extra.stabbed = Some(Vec::new());
    }
    true
}

/// `LivingEntity.stopUsingItem`: `recentKineticEnemies` is gone.
pub fn stop_using_item(m: &mut Mob) {
    if is_using_item(m) {
        m.extra.using_item = 0;
    }
    m.extra.stabbed = None;
}

/// `LivingEntity.updatingUsingItem` of a kinetic weapon, in `LivingEntity.tick`
/// before the AI: the stab of this tick, then one more tick used. A use whose
/// weapon left the main hand ends. `known_speed` is what the mob moved last
/// tick (`Entity.lastKnownSpeed`).
pub fn update_using_item(m: &mut Mob, w: &MobWorld, known_speed: Vec3, events: &mut Vec<MobEvent>) {
    if m.extra.stabbed.is_none() {
        return;
    }
    let Some(kinetic) = main_hand_kinetic(m).filter(|_| is_using_item(m)) else {
        stop_using_item(m);
        return;
    };
    // `ItemStack.onUseTick` gets the ticks left; the use began at 1.
    let ticks_used = m.extra.using_item - 1;
    damage_entities(m, &kinetic, ticks_used, w, known_speed, events);
    count_use_tick(m);
}

/// One more tick of a use. Vanilla counts `useItemRemaining` down as a Java
/// int, which a mod may set to anything; here the ticks used count up, and a
/// counter a mod pushed to `i32::MAX` stays there rather than wrapping below
/// 1, which would end the use that vanilla keeps running.
pub fn count_use_tick(m: &mut Mob) {
    if is_using_item(m) {
        m.extra.using_item = m.extra.using_item.saturating_add(1);
    }
}

/// What a stab can meet: who, where and how fast it moves per second.
struct Candidate {
    who: Who,
    bounds: Aabb,
    speed: Vec3,
}

/// The entities a stab may hit (`PiercingWeapon.canHitEntity`): the player
/// the mob sees and the other living mobs near it, but not one sharing its
/// root vehicle (`Entity.isPassengerOfSameVehicle`: the mount it sits on,
/// every vehicle above that, and every rider on the stack), and not one
/// `isInvulnerableToPiercingWeapon` (the `Invulnerable` flag or its window):
/// vanilla excludes those entirely, with no knockback and no stabbed memory.
fn candidates(m: &Mob, w: &MobWorld) -> Vec<Candidate> {
    let root = root_vehicle(w, m.id, m.extra.mount);
    let mut out = Vec::new();
    if let Some(p) = w
        .selected_player()
        .filter(|p| p.alive && !p.spectator && !p.entity_invulnerable)
    {
        // `isPassengerOfSameVehicle` binds the player target too: a player
        // on the attacker's stack (its own root vehicle equals the
        // attacker's) is not hittable. The player's root comes from the
        // vehicle it rides; unmounted, it is the player itself, known by
        // its identity. A passenger whose vehicle the snapshot does not
        // name (a LAN guest) keeps the old inclusion.
        let shares = match p.riding_vehicle {
            Some(v) => root_vehicle(w, v, Some(v)) == root,
            None => {
                !p.passenger
                    && w.selected_player_identity()
                        .is_some_and(|(_, id)| id == root)
            }
        };
        if !shares {
            out.push(Candidate {
                who: Who::Player,
                bounds: p.bounds,
                speed: p.velocity.scale(20.0),
            });
        }
    }
    let r = 6.0;
    let area = m.bounds().inflate(Vec3::new(r, r, r));
    for s in w.others_near(area) {
        if s.id == m.id || !s.alive || s.invulnerable || root_vehicle(w, s.id, s.vehicle) == root {
            continue;
        }
        out.push(Candidate {
            who: Who::Mob(s.id),
            bounds: s.bounds,
            speed: s.known_speed.scale(20.0),
        });
    }
    out
}

/// `Entity.getHeadLookAngle`: `calculateViewVector(xRot, yHeadRot)`.
fn head_look_angle(m: &Mob) -> Vec3 {
    let to_rad = std::f32::consts::PI / 180.0;
    let x = m.head_pitch * to_rad;
    let y = -m.head_yaw * to_rad;
    let (y_cos, y_sin, x_cos, x_sin) = (y.mcos(), y.msin(), x.mcos(), x.msin());
    Vec3::new(
        f64::from(y_sin * x_cos),
        f64::from(-x_sin),
        f64::from(y_cos * x_cos),
    )
}

/// `KineticWeapon.getMotion`: the known speed per second of the attacker, or
/// of its root vehicle when it rides (`getRootVehicle`), not merely the
/// mount it sits on. A root vehicle that is no mob in the snapshot (a boat)
/// leaves the attacker's own known speed.
fn motion(m: &Mob, w: &MobWorld, known_speed: Vec3) -> Vec3 {
    if m.extra.mount.is_some() {
        let root = root_vehicle(w, m.id, m.extra.mount);
        if let Some(s) = w.seen(root) {
            return s.known_speed.scale(20.0);
        }
    }
    known_speed.scale(20.0)
}

/// `LivingEntity.getAttackRangeWith(mainHand)`'s effective ranges for a
/// mob: the held stack's `attack_range` patch (times its `mob_factor`)
/// replaces the builtin spear reach, and one explicitly removed
/// (`!minecraft:attack_range`) falls back to `AttackRange.defaultFor`
/// (0 to the entity interaction range, no margin) — the same read the
/// melee check makes (`goals`' `active_attack_range`), with the margin.
fn mob_reach(m: &Mob) -> (f32, f32, f32) {
    let builtin = (
        REACH.min * REACH.mob_factor,
        REACH.max * REACH.mob_factor,
        REACH.hitbox_margin,
    );
    let Some(data) = m.extra.main_hand_stack().and_then(|s| s.data()) else {
        return builtin;
    };
    if data.other("!minecraft:attack_range").is_some() {
        return (0.0, 3.0, 0.0);
    }
    let Some(range) = data.other("minecraft:attack_range") else {
        return builtin;
    };
    let float = |key: &str, default: f32| match range.get(key) {
        Some(horizon_core::nbt::Tag::Float(bits)) => f32::from_bits(*bits),
        Some(horizon_core::nbt::Tag::Double(bits)) => f64::from_bits(*bits) as f32,
        Some(horizon_core::nbt::Tag::Int(v)) => *v as f32,
        _ => default,
    };
    let factor = float("mob_factor", 1.0);
    (
        float("min_reach", 0.0) * factor,
        float("max_reach", 3.0) * factor,
        float("hitbox_margin", 0.3),
    )
}

/// `KineticWeapon.damageEntities` for a mob: from `delay_ticks` of the use
/// on, every entity along the view that the speed allows is stabbed, once in
/// `contact_cooldown_ticks` each. A mob's conditions are scaled by 0.2 and
/// its reach is its stack's `AttackRange` (see `mob_reach`).
fn damage_entities(
    m: &mut Mob,
    k: &Kinetic,
    ticks_used: i32,
    w: &MobWorld,
    known_speed: Vec3,
    events: &mut Vec<MobEvent>,
) {
    if ticks_used < k.delay_ticks {
        return;
    }
    let ticks_used = ticks_used - k.delay_ticks;
    let look = m.look_angle();
    let look = Vec3::new(look[0], look[1], look[2]);
    let attacker_speed = look.dot(motion(m, w, known_speed));
    // `AttackRange.effectiveMinRange` and `effectiveMaxRange` of a mob,
    // from the stack in its main hand.
    let reach = mob_reach(m);
    let targets = candidates(m, w);
    let boxes: Vec<(usize, Aabb)> = targets
        .iter()
        .enumerate()
        .map(|(i, t)| (i, t.bounds))
        .collect();
    let eye = Vec3::new(m.position.x, m.eye_y(), m.position.z);
    let hits = hits_in_reach(
        &boxes,
        eye,
        head_look_angle(m),
        m.velocity,
        reach,
        |from, to| w.clip_block(from, to),
    );
    let now = w.game_time;
    let action_factor = f64::from(0.2_f32);
    // The attack damage attribute's base value.
    let base = m.attrs.attack_damage;
    let mut affected = false;
    for (i, _) in hits {
        let target = &targets[i];
        let recent = m.extra.stabbed.as_ref().is_some_and(|stabbed| {
            stabbed.iter().any(|&(who, at)| {
                who == target.who && now - at < i64::from(k.contact_cooldown_ticks)
            })
        });
        if recent {
            continue;
        }
        // `LivingEntity.rememberStabbedEntity`.
        if let Some(stabbed) = m.extra.stabbed.as_mut() {
            match stabbed.iter_mut().find(|(who, _)| *who == target.who) {
                Some(entry) => entry.1 = now,
                None => stabbed.push((target.who, now)),
            }
        }
        let relative = (attacker_speed - look.dot(target.speed)).max(0.0);
        let dismounts = k
            .dismount
            .test(ticks_used, attacker_speed, relative, action_factor);
        let pushes = k
            .knockback
            .test(ticks_used, attacker_speed, relative, action_factor);
        let damages = k
            .damage
            .test(ticks_used, attacker_speed, relative, action_factor);
        if dismounts || pushes || damages {
            let amount = base + (relative * f64::from(k.damage_multiplier)).floor() as i32 as f32;
            affected |= stab_attack(
                m,
                target.who,
                amount,
                (damages, pushes, dismounts),
                w,
                events,
            );
        }
    }
    if affected {
        // `Level.broadcastEntityEvent(mob, 2)`: the hit is felt and heard.
        events.push(MobEvent::EntityEvent {
            mob: m.id,
            event: 2,
            at: [m.position.x, m.position.y, m.position.z],
        });
    }
}

/// `LivingEntity.stabAttack` of a mob on `target`, with what the conditions
/// allow (`deals_damage`, `deals_knockback`, `dismounts`): whether it was
/// affected. The damage and the pushes are the game's events; a hit that
/// the target's damage cooldown refuses still counts as landed here.
fn stab_attack(
    m: &mut Mob,
    target: Who,
    base_damage: f32,
    (deals_damage, deals_knockback, dismounts): (bool, bool, bool),
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) -> bool {
    let species = match target {
        Who::Mob(id) => w.seen(id).map(|s| s.species),
        Who::Player => None,
    };
    // `EnchantmentHelper.modifyDamage`.
    let damage = base_damage + gear::melee_bonus(m, species);
    let from = [m.position.x, m.position.y, m.position.z];
    // `weaponItem.getDamageSource(this)`: the stack's `damage_type`
    // component when it sets one, else the spear item's own source.
    let (kind, kind_name) = spear_damage_kind(m);
    let source = Damage {
        kind,
        attacker: Some(Who::Mob(m.id)),
        from: Some(from),
        attacker_species: Some(m.species()),
        direct: true,
        direct_on_fire: false,
    };
    let mut affected = deals_knockback;
    if deals_damage {
        match target {
            Who::Player => {
                events.push(w.route_player_event(MobEvent::DamagePlayer {
                    amount: damage,
                    from,
                    kind: kind_name,
                    attack: true,
                    wielder: Some(m.id),
                }));
                // `EnchantmentHelper.doPostAttackEffects`, only once the
                // stab's damage landed (`LivingEntity.stabAttack`): Fire
                // Aspect.
                let burn = gear::fire_aspect(m);
                if burn > 0 {
                    events.push(w.route_player_event(MobEvent::IgniteIfHit(target, burn)));
                }
            }
            Who::Mob(id) => {
                events.push(MobEvent::AttackMob {
                    target: id,
                    amount: damage,
                    source,
                });
                // `EnchantmentHelper.doPostAttackEffects` of the attacker
                // weapon (Fire Aspect, Bane of Arthropods): the game runs
                // it only when this hit landed.
                events.push(MobEvent::StabPostAttack {
                    attacker: m.id,
                    target: id,
                    damage_type: kind_name,
                });
            }
        }
        affected = true;
    }
    if deals_knockback {
        cause_extra_knockback(m, target, 0.4_f32, source, w, events);
        // `LivingEntity.getKnockback`: the `attack_knockback` attribute plus
        // the Knockback enchantment (`modifyKnockback`), halved.
        let power = (m.attrs.attack_knockback as f32 + gear::knockback(m) as f32) / 2.0;
        cause_extra_knockback(m, target, power, source, w, events);
    }
    // `LivingEntity.stabAttack`: `!target.is(CANNOT_BE_DISMOUNTED_BY_ITEM_USAGE)`.
    let immune = match target {
        Who::Mob(id) => w
            .seen(id)
            .is_some_and(|s| s.kind.flags.cannot_be_dismounted_by_item_usage),
        Who::Player => w.entity_type_is(
            "minecraft:cannot_be_dismounted_by_item_usage",
            "minecraft:player",
        ),
    };
    let dismounted = dismounts && !immune && w.target_info(target).is_some_and(|t| t.passenger);
    if dismounted {
        affected = true;
        events.push(w.route_player_event(MobEvent::StabDismount { target }));
    }
    if affected {
        events.push(w.set_last_hurt_mob(m.id, target, !deals_knockback && !dismounted));
        // `LivingEntity.stabAttack` ends with `playAttackSound` once the
        // stab affected its target. A damaging stab of a mob leaves the
        // axolotl's sound to `mob_hits_mob`, which plays it when the hit
        // lands hurt, so it is not played twice; a knockback-only stab
        // and a stab of the player still play it here.
        play_attack_sound(m, events, deals_damage && matches!(target, Who::Mob(_)));
    }
    affected
}

/// `ItemStack.getDamageSource` of the weapon in the main hand: its
/// `damage_type` component's type when the stack sets one, else the spear
/// type every kinetic item's own source is. A type other than the spear's
/// rides as a named kind whose tags the game re-resolves from its catalog
/// when the hit lands (the mob tick has none).
fn spear_damage_kind(m: &Mob) -> (DamageKind, &'static str) {
    use horizon_core::nbt::Tag;
    let name = m
        .extra
        .main_hand_stack()
        .and_then(|stack| stack.data())
        .and_then(|data| data.other("minecraft:damage_type"));
    let name = match name {
        Some(Tag::String(id)) => {
            let id = id.to_string_lossy();
            if id.is_empty() {
                return (DamageKind::Spear, "minecraft:spear");
            } else if id.contains(':') {
                id
            } else {
                format!("minecraft:{id}")
            }
        }
        _ => return (DamageKind::Spear, "minecraft:spear"),
    };
    if name == "minecraft:spear" {
        return (DamageKind::Spear, "minecraft:spear");
    }
    let named = NamedDamage::bare(&name);
    (DamageKind::Named(named), named.name)
}

/// `LivingEntity.playAttackSound` of the stabbing mob, as the melee path in
/// `combat::do_hurt_target` plays it: the species overrides (Creaking,
/// Rabbit, Panda, Axolotl, Dolphin) and nothing for the rest. With
/// `damaging_mob`, the axolotl's sound is skipped: `mob_hits_mob` plays it
/// for the damaging hit on a mob, and this stab must not play it again.
fn play_attack_sound(m: &mut Mob, events: &mut Vec<MobEvent>, damaging_mob: bool) {
    if super::creaking::is_creaking(m) {
        m.voice("entity.creaking.attack", events);
    }
    if m.species() == Species::Rabbit {
        super::rabbit::attack_sound(m, events);
    }
    let at = [m.position.x, m.position.y, m.position.z];
    let sound = match m.species() {
        Species::Panda => Some("entity.panda.bite"),
        Species::Axolotl if !damaging_mob => Some("entity.axolotl.attack"),
        Species::Dolphin => Some("entity.dolphin.attack"),
        _ => None,
    };
    if let Some(sound) = sound
        && !m.silent
    {
        events.push(MobEvent::Sound(sound, at, 1.0, 1.0));
    }
}

/// `LivingEntity.causeExtraKnockback`: a push along the attacker's facing,
/// which slows the attacker.
fn cause_extra_knockback(
    m: &mut Mob,
    target: Who,
    power: f32,
    source: Damage,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if power <= 0.0 {
        return;
    }
    let to_rad = std::f32::consts::PI / 180.0;
    events.push(w.route_player_event(MobEvent::Knockback {
        target,
        power: f64::from(power),
        x: f64::from((m.yaw * to_rad).msin()),
        z: f64::from(-(m.yaw * to_rad).mcos()),
        source,
        apply_blocking: None,
    }));
    m.velocity = Vec3::new(m.velocity.x * 0.6, m.velocity.y, m.velocity.z * 0.6);
}

/// `Mob.chargeSpeedModifier` of the root vehicle, as the spear behaviours
/// read it (`((Mob) mob.getRootVehicle()).chargeSpeedModifier()`, 1.0 when
/// the root vehicle is no mob): a zombie horse runs 1.4 times as fast with a
/// charging rider, a camel husk 4 times, on the whole stack above them.
fn charge_speed_modifier(m: &Mob, w: &MobWorld) -> f32 {
    let root = root_vehicle(w, m.id, m.extra.mount);
    let species = if root == m.id {
        Some(m.species())
    } else {
        w.seen(root).map(|s| s.species)
    };
    match species {
        Some(Species::ZombieHorse) => 1.4,
        Some(Species::CamelHusk) => 4.0,
        _ => 1.0,
    }
}

/// `Entity.isPassenger` as the 2 blocks it adds to the charge distances.
fn passenger_distance(m: &Mob) -> i32 {
    if m.extra.mount.is_some() { 2 } else { 0 }
}

/// `ableToAttack` of `SpearUseGoal` and the spear behaviours: a target and a
/// kinetic weapon in the main hand.
fn able_to_attack(m: &Mob, w: &MobWorld) -> bool {
    m.target_info(w).is_some() && main_hand_kinetic(m).is_some()
}

/// `SpearUseGoal.SpearUseState`: where a charge is.
#[derive(Clone, Debug)]
struct SpearUseState {
    engage_time: i32,
    fleeing_time: i32,
    away_pos: Option<[f64; 3]>,
    done: bool,
}
impl SpearUseState {
    /// `SpearUseState.<init>`: not engaged and not fleeing yet.
    fn new() -> Self {
        Self {
            engage_time: -1,
            fleeing_time: -1,
            away_pos: None,
            done: false,
        }
    }
    /// `SpearUseState.notEngagedYet`.
    fn not_engaged_yet(&self) -> bool {
        self.engage_time < 0
    }
    /// `SpearUseState.startEngagement`: the spear stays down for `spear_down_time` goal ticks.
    fn start_engagement(&mut self, spear_down_time: i32) {
        self.engage_time = spear_down_time;
    }
    /// `SpearUseState.tickAndCheckEngagement`: whether the time ran out.
    fn tick_and_check_engagement(&mut self) -> bool {
        if self.engage_time > 0 {
            self.engage_time -= 1;
            if self.engage_time == 0 {
                return true;
            }
        }
        false
    }
    /// `SpearUseState.tickAndCheckFleeing`: whether it fled for too long.
    fn tick_and_check_fleeing(&mut self) -> bool {
        if self.fleeing_time > 0 {
            self.fleeing_time += 1;
            if self.fleeing_time > SpearUse::MAX_FLEEING_TIME {
                self.done = true;
                return true;
            }
        }
        false
    }
}

/// `SpearUseGoal`: with a spear in hand and a target, walk up to the
/// approach distance, lower the spear and charge until its use time ends,
/// back off 9 to 11 blocks and start over.
#[derive(Clone, Debug)]
pub struct SpearUse {
    speed_modifier_when_charging: f64,
    speed_modifier_when_repositioning: f64,
    approach_distance_sq: f32,
    target_in_range_radius_sq: f32,
    state: Option<SpearUseState>,
}
impl SpearUse {
    /// `SpearUseGoal.MAX_FLEEING_TIME`: `reducedTickDelay(100)`.
    const MAX_FLEEING_TIME: i32 = 50;

    pub fn new(
        speed_modifier_when_charging: f64,
        speed_modifier_when_repositioning: f64,
        approach_distance: f32,
        target_in_range_radius: f32,
    ) -> Self {
        Self {
            speed_modifier_when_charging,
            speed_modifier_when_repositioning,
            approach_distance_sq: approach_distance * approach_distance,
            target_in_range_radius_sq: target_in_range_radius * target_in_range_radius,
            state: None,
        }
    }

    /// `SpearUseGoal.getKineticWeaponUseDuration`.
    fn kinetic_weapon_use_duration(m: &Mob) -> i32 {
        reduced(main_hand_kinetic(m).map_or(0, |k| k.damage_use_duration()))
    }

    /// The part of `SpearUseGoal.tick` that works on the state.
    fn step(&self, state: &mut SpearUseState, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else { return };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        let target_dist_sqr = m.distance_sqr(t.position);
        let speed_modifier = f64::from(charge_speed_modifier(m, cx.w));
        let mount_distance = passenger_distance(m);
        let at = [t.position.x, t.eye_y, t.position.z];
        m.turn_to(at, 30.0, 30.0);
        m.look_at_speed(at, 30.0, 30.0);
        if state.not_engaged_yet() {
            if target_dist_sqr > f64::from(self.approach_distance_sq) {
                m.nav_move_to_entity(
                    cx.w,
                    [t.position.x, t.position.y, t.position.z],
                    1,
                    speed_modifier * self.speed_modifier_when_repositioning,
                );
                return;
            }
            state.start_engagement(Self::kinetic_weapon_use_duration(m));
            start_using_item(m, false);
        }
        if state.tick_and_check_engagement() {
            stop_using_item(m);
            let distance = target_dist_sqr.sqrt();
            state.away_pos = m.land_random_pos_away_between(
                cx.w,
                0.0_f64.max(f64::from(9 + mount_distance) - distance),
                1.0_f64.max(f64::from(11 + mount_distance) - distance),
                7,
                [t.position.x, t.position.y, t.position.z],
            );
            state.fleeing_time = 1;
        }
        if !state.tick_and_check_fleeing() {
            if let Some(away) = state.away_pos {
                m.nav_move_to(
                    cx.w,
                    away,
                    speed_modifier * self.speed_modifier_when_repositioning,
                );
                if m.ai.nav.is_done() {
                    if state.fleeing_time > 0 {
                        state.done = true;
                        return;
                    }
                    state.away_pos = None;
                }
            } else {
                m.nav_move_to_entity(
                    cx.w,
                    [t.position.x, t.position.y, t.position.z],
                    1,
                    speed_modifier * self.speed_modifier_when_charging,
                );
                if target_dist_sqr < f64::from(self.target_in_range_radius_sq) || m.ai.nav.is_done()
                {
                    let distance = target_dist_sqr.sqrt();
                    state.away_pos = m.land_random_pos_away_between(
                        cx.w,
                        f64::from(6 + mount_distance) - distance,
                        f64::from(7 + mount_distance) - distance,
                        7,
                        [t.position.x, t.position.y, t.position.z],
                    );
                }
            }
        }
    }
}
impl Goal for SpearUse {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    /// `SpearUseGoal.canUse`: able to attack and not using an item.
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        able_to_attack(m, cx.w) && !is_using_item(m)
    }
    /// `SpearUseGoal.canContinueToUse`.
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.state.as_ref().is_some_and(|s| !s.done) && able_to_attack(m, cx.w)
    }
    /// `SpearUseGoal.start`: aggressive, with a new state.
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.ai.aggressive = true;
        self.state = Some(SpearUseState::new());
    }
    /// `SpearUseGoal.stop`: the navigation stops, the spear goes down.
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
        m.ai.aggressive = false;
        self.state = None;
        stop_using_item(m);
    }
    /// `SpearUseGoal.tick`.
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(mut state) = self.state.take() {
            self.step(&mut state, m, cx);
            self.state = Some(state);
        }
    }
}

/// `SpearAttack.SpearStatus`: where a piglin is in its charge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpearStatus {
    Approach,
    Charging,
    Retreat,
}

/// The spear memories of a piglin's brain (`SPEAR_STATUS` and the like). None
/// of them is saved: they have no codec.
#[derive(Clone, Debug, Default)]
pub struct Memories {
    /// `SPEAR_STATUS`.
    pub status: Option<SpearStatus>,
    /// `SPEAR_ENGAGE_TIME`: ticks of the charge left.
    pub engage_time: Option<i32>,
    /// `SPEAR_CHARGE_POSITION`: where the charge goes to reposition.
    pub charge_position: Option<[f64; 3]>,
    /// `SPEAR_FLEEING_TIME`: ticks spent backing off.
    pub fleeing_time: Option<i32>,
    /// `SPEAR_FLEEING_POSITION`: where it backs off to.
    pub fleeing_position: Option<[f64; 3]>,
}

/// A piglin's `LOOK_TARGET` of an `EntityTracker(target, true)`: its eyes
/// follow the target's eyes.
fn look_at_target(m: &mut Mob, eye: [f64; 3]) {
    m.look_at(eye);
}

/// `SpearApproach.checkExtraStartConditions`: able to attack and not using an
/// item. The behaviour also needs `SPEAR_STATUS` to be absent.
fn approach_check_extra_start_conditions(m: &Mob, w: &MobWorld) -> bool {
    able_to_attack(m, w) && !is_using_item(m)
}

/// `SpearApproach.start`: aggressive, and the status is APPROACH.
fn approach_start(m: &mut Mob) {
    m.ai.aggressive = true;
    m.extra.piglin.spear.status = Some(SpearStatus::Approach);
}

/// `SpearApproach.canStillUse`: able to attack and still farther from the
/// target than the approach distance (`farEnough`).
fn approach_can_still_use(m: &Mob, w: &MobWorld) -> bool {
    let Some(t) = m.target_info(w) else {
        return false;
    };
    able_to_attack(m, w)
        && m.distance_sqr(t.position) > f64::from(PiglinSpear::APPROACH_DISTANCE_SQ)
}

/// `SpearApproach.tick`: look at the target and walk up to it.
fn approach_tick(m: &mut Mob, cx: &mut Cx) {
    let Some(t) = m.target_info(cx.w) else { return };
    let speed_modifier = f64::from(charge_speed_modifier(m, cx.w));
    look_at_target(m, [t.position.x, t.eye_y, t.position.z]);
    m.nav_move_to_entity(
        cx.w,
        [t.position.x, t.position.y, t.position.z],
        1,
        speed_modifier * PiglinSpear::SPEED_MODIFIER_WHEN_REPOSITIONING,
    );
}

/// `SpearApproach.stop`: the walk ends and the charge is next.
fn approach_stop(m: &mut Mob) {
    m.nav_stop();
    m.extra.piglin.spear.status = Some(SpearStatus::Charging);
}

/// `SpearAttack.checkExtraStartConditions`: the status is CHARGING, able to
/// attack and not using an item.
fn attack_check_extra_start_conditions(m: &Mob, w: &MobWorld) -> bool {
    m.extra.piglin.spear.status.unwrap_or(SpearStatus::Approach) == SpearStatus::Charging
        && able_to_attack(m, w)
        && !is_using_item(m)
}

/// `SpearAttack.getKineticWeaponUseDuration`.
fn attack_kinetic_weapon_use_duration(m: &Mob) -> i32 {
    main_hand_kinetic(m).map_or(0, |k| k.damage_use_duration())
}

/// `SpearAttack.start`: aggressive, the charge lasts the weapon's use time,
/// and the spear goes up.
fn attack_start(m: &mut Mob) {
    m.ai.aggressive = true;
    m.extra.piglin.spear.engage_time = Some(attack_kinetic_weapon_use_duration(m));
    m.extra.piglin.spear.charge_position = None;
    start_using_item(m, false);
}

/// `SpearAttack.canStillUse`: time left to charge and able to attack.
fn attack_can_still_use(m: &Mob, w: &MobWorld) -> bool {
    m.extra.piglin.spear.engage_time.unwrap_or(0) > 0 && able_to_attack(m, w)
}

/// `SpearAttack.tick`: look at the target, count the charge down and keep
/// moving: run at the target, and once within 2 blocks of it (or at the end
/// of the path) pick a spot 6 to 7 blocks past it to reposition to, then run
/// at the target again from there.
fn attack_tick(m: &mut Mob, cx: &mut Cx) {
    let Some(t) = m.target_info(cx.w) else { return };
    let target_dist_sqr = m.distance_sqr(t.position);
    let speed_modifier = f64::from(charge_speed_modifier(m, cx.w));
    let mount_distance = passenger_distance(m);
    look_at_target(m, [t.position.x, t.eye_y, t.position.z]);
    let left = m.extra.piglin.spear.engage_time.unwrap_or(0) - 1;
    m.extra.piglin.spear.engage_time = Some(left);
    if let Some(away) = m.extra.piglin.spear.charge_position {
        m.nav_move_to(
            cx.w,
            away,
            speed_modifier * PiglinSpear::SPEED_MODIFIER_WHEN_REPOSITIONING,
        );
        if m.ai.nav.is_done() {
            m.extra.piglin.spear.charge_position = None;
        }
    } else {
        m.nav_move_to_entity(
            cx.w,
            [t.position.x, t.position.y, t.position.z],
            1,
            speed_modifier * PiglinSpear::SPEED_MODIFIER_WHEN_CHARGING,
        );
        if target_dist_sqr < f64::from(PiglinSpear::TARGET_IN_RANGE_RADIUS_SQ) || m.ai.nav.is_done()
        {
            let distance = target_dist_sqr.sqrt();
            m.extra.piglin.spear.charge_position = m.land_random_pos_away_between(
                cx.w,
                f64::from(6 + mount_distance) - distance,
                f64::from(7 + mount_distance) - distance,
                7,
                [t.position.x, t.position.y, t.position.z],
            );
        }
    }
}

/// `SpearAttack.stop`: the walk ends, the spear goes down and the retreat is next.
fn attack_stop(m: &mut Mob) {
    m.nav_stop();
    stop_using_item(m);
    m.extra.piglin.spear.charge_position = None;
    m.extra.piglin.spear.engage_time = None;
    m.extra.piglin.spear.status = Some(SpearStatus::Retreat);
}

/// `SpearRetreat.checkExtraStartConditions`: able to attack, not using an
/// item, the status RETREAT and a spot 9 to 11 blocks from the target to back
/// off to (2 more on a mount), which becomes `SPEAR_FLEEING_POSITION`.
fn retreat_check_extra_start_conditions(m: &mut Mob, cx: &mut Cx) -> bool {
    if !able_to_attack(m, cx.w) || is_using_item(m) {
        return false;
    }
    if m.extra.piglin.spear.status.unwrap_or(SpearStatus::Approach) != SpearStatus::Retreat {
        return false;
    }
    let Some(t) = m.target_info(cx.w) else {
        return false;
    };
    let mount_distance = passenger_distance(m);
    let distance = m.distance_sqr(t.position).sqrt();
    let Some(away) = m.land_random_pos_away_between(
        cx.w,
        0.0_f64.max(f64::from(9 + mount_distance) - distance),
        1.0_f64.max(f64::from(11 + mount_distance) - distance),
        7,
        [t.position.x, t.position.y, t.position.z],
    ) else {
        return false;
    };
    m.extra.piglin.spear.fleeing_position = Some(away);
    true
}

/// `SpearRetreat.start`: aggressive, with no time spent backing off yet.
fn retreat_start(m: &mut Mob) {
    m.ai.aggressive = true;
    m.extra.piglin.spear.fleeing_time = Some(0);
}

/// `SpearRetreat.canStillUse`: under 100 ticks backing off, with a spot to
/// back off to, a walk going on and able to attack.
fn retreat_can_still_use(m: &Mob, w: &MobWorld) -> bool {
    m.extra.piglin.spear.fleeing_time.unwrap_or(100) < 100
        && m.extra.piglin.spear.fleeing_position.is_some()
        && !m.ai.nav.is_done()
        && able_to_attack(m, w)
}

/// `SpearRetreat.tick`: look at the target, count the time and walk to the spot.
fn retreat_tick(m: &mut Mob, cx: &mut Cx) {
    let Some(t) = m.target_info(cx.w) else { return };
    let speed_modifier = f64::from(charge_speed_modifier(m, cx.w));
    look_at_target(m, [t.position.x, t.eye_y, t.position.z]);
    let time = m.extra.piglin.spear.fleeing_time.unwrap_or(0) + 1;
    m.extra.piglin.spear.fleeing_time = Some(time);
    if let Some(away) = m.extra.piglin.spear.fleeing_position {
        m.nav_move_to(
            cx.w,
            away,
            speed_modifier * PiglinSpear::SPEED_MODIFIER_WHEN_REPOSITIONING,
        );
    }
}

/// `SpearRetreat.stop`: the walk ends, the spear is down and the charge starts over.
fn retreat_stop(m: &mut Mob) {
    m.nav_stop();
    m.ai.aggressive = false;
    stop_using_item(m);
    m.extra.piglin.spear.fleeing_time = None;
    m.extra.piglin.spear.fleeing_position = None;
    m.extra.piglin.spear.status = None;
}

/// The spear behaviours of a piglin's fight activity, `SpearApproach`,
/// `SpearAttack` and `SpearRetreat`: each starts on the `SPEAR_STATUS` the
/// one before it leaves. The goal runs them in the order of `Brain.tick`:
/// the ones not running try to start, then the running ones tick or stop.
/// Fight is the activity while the piglin has a target; a piglin with a
/// spear never melees (`NoMeleeWithSpear`).
#[derive(Clone, Debug)]
pub struct PiglinSpear {
    approach: Timed,
    attack: Timed,
    retreat: Timed,
}
impl PiglinSpear {
    /// `new SpearApproach(1.0, 10.0F)`: the squared approach distance.
    const APPROACH_DISTANCE_SQ: f32 = 10.0 * 10.0;
    /// `new SpearAttack(1.0, 1.0, 2.0F)`: the speed charging and the squared
    /// radius around the target that ends the run at it.
    const SPEED_MODIFIER_WHEN_CHARGING: f64 = 1.0;
    const TARGET_IN_RANGE_RADIUS_SQ: f32 = 2.0 * 2.0;
    /// The `speedModifierWhenRepositioning` of the three behaviours.
    const SPEED_MODIFIER_WHEN_REPOSITIONING: f64 = 1.0;

    pub fn new() -> Self {
        Self {
            // `Behavior(Map)`: a duration of 60 ticks (which `timedOut` ignores).
            approach: Timed::new(60, 60),
            attack: Timed::new(60, 60),
            // `super(Map, 100)`: a timeout of 100 ticks.
            retreat: Timed::new(100, 100),
        }
    }

    /// Whether the piglin is fighting (it has a target) with a kinetic weapon.
    fn fighting_with_spear(m: &Mob) -> bool {
        m.ai.target.is_some() && main_hand_kinetic(m).is_some()
    }
}
impl Default for PiglinSpear {
    fn default() -> Self {
        Self::new()
    }
}
impl Goal for PiglinSpear {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        Self::fighting_with_spear(m)
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        Self::fighting_with_spear(m)
    }
    fn every_tick(&self) -> bool {
        true
    }
    /// `Behavior.doStop` of the behaviours still running when the fight ends.
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        if self.approach.running {
            self.approach.running = false;
            approach_stop(m);
        }
        if self.attack.running {
            self.attack.running = false;
            attack_stop(m);
        }
        if self.retreat.running {
            self.retreat.running = false;
            retreat_stop(m);
        }
    }
    /// `Brain.tick`'s `startEachNonRunningBehavior`, then `tickEachRunningBehavior`.
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let now = cx.w.game_time;
        if !self.approach.running
            && m.extra.piglin.spear.status.is_none()
            && approach_check_extra_start_conditions(m, cx.w)
        {
            self.approach.begin(cx.level.random(), now);
            approach_start(m);
        }
        if !self.attack.running
            && m.extra.piglin.spear.status.is_some()
            && attack_check_extra_start_conditions(m, cx.w)
        {
            self.attack.begin(cx.level.random(), now);
            attack_start(m);
        }
        if !self.retreat.running
            && m.extra.piglin.spear.status.is_some()
            && retreat_check_extra_start_conditions(m, cx)
        {
            self.retreat.begin(cx.level.random(), now);
            retreat_start(m);
        }
        if self.approach.running {
            if approach_can_still_use(m, cx.w) {
                approach_tick(m, cx);
            } else {
                self.approach.running = false;
                approach_stop(m);
            }
        }
        if self.attack.running {
            if attack_can_still_use(m, cx.w) {
                attack_tick(m, cx);
            } else {
                self.attack.running = false;
                attack_stop(m);
            }
        }
        if self.retreat.running {
            if !self.retreat.timed_out(now) && retreat_can_still_use(m, cx.w) {
                retreat_tick(m, cx);
            } else {
                self.retreat.running = false;
                retreat_stop(m);
            }
        }
    }
}

/// `MeleeAttack.isHoldingUsableNonMeleeWeapon`: a piglin holding a kinetic
/// weapon (`canUseNonMeleeWeapon`) never melees; its spear behaviours attack.
#[derive(Clone, Debug)]
pub struct NoMeleeWithSpear<G>(pub G);
/// A kinetic weapon or a crossbow in the main hand: the melee goal stays off.
pub(super) fn holds_non_melee_weapon(m: &Mob) -> bool {
    main_hand_kinetic(m).is_some() || m.extra.main_hand_id() == Some("minecraft:crossbow")
}
impl<G: Goal + Clone + 'static> Goal for NoMeleeWithSpear<G> {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !holds_non_melee_weapon(m) && self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !holds_non_melee_weapon(m) && self.0.can_continue(m, cx)
    }
    fn interruptable(&self) -> bool {
        self.0.interruptable()
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Mob, REACH, Who, candidates, charge_speed_modifier, count_use_tick, is_using_item,
        mob_reach, motion, seconds_to_disable_blocking, stab_attack, start_using_item,
    };
    use crate::mobs::MobEvent;
    use crate::mobs::Species;
    use horizon_core::geometry::Vec3;

    fn spear_zombie() -> Mob {
        let mut m = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        m.extra.set_slot_id(
            horizon_items::equipment::MAINHAND,
            Some("minecraft:iron_spear".into()),
        );
        m
    }

    /// The issue's repro (#20718): a zombie's stick given a `weapon` component
    /// disables a shield for its seconds (the stack's component, not the
    /// item's default), and the main hand's weapon disables nothing while the
    /// off hand is in use.
    #[test]
    fn the_held_stacks_weapon_component_decides_a_shields_cooldown() {
        let items = crate::items::Items::empty();
        let mut m = spear_zombie();
        let mut stick = crate::items::ItemStack::new("minecraft:stick", 1);
        assert_eq!(seconds_to_disable_blocking(&m, &items), 0.0, "no weapon");
        let weapon =
            crate::item_data::command_components("[weapon={disable_blocking_for_seconds:5f}]")
                .unwrap();
        (stick.damage, stick.extra) = crate::item_data::decode_components(Some(&weapon));
        m.extra.set_main_hand_stack(Some(stick));
        assert_eq!(seconds_to_disable_blocking(&m, &items), 5.0, "the stack's");

        m.extra.using_item = 1;
        m.extra.using_off_hand = true;
        assert_eq!(
            seconds_to_disable_blocking(&m, &items),
            0.0,
            "off hand in use"
        );
        m.extra.using_off_hand = false;
        assert_eq!(
            seconds_to_disable_blocking(&m, &items),
            5.0,
            "main hand in use"
        );
    }

    /// `LivingEntity.getKnockback` of a stab: the attacker's
    /// `attack_knockback` attribute (the ravager's base 1.5) plus its
    /// Knockback enchantment level (1), halved — a push of 1.25 after the
    /// stab's own 0.4.
    #[test]
    #[ignore = "daily"]
    fn a_stabs_knockback_counts_the_attack_knockback_attribute() {
        use super::stab_attack;
        use crate::mobs::{MobEvent, Who, gear, world::with_test_world};
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;
        let mut powers: Vec<f64> = Vec::new();
        let ran = with_test_world(&[], |w, types| {
            let mut m = Mob::new(
                1,
                Arc::new(types.types["minecraft:ravager"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            m.extra
                .set_main_hand_stack(Some(crate::items::ItemStack::new(
                    "minecraft:iron_spear",
                    1,
                )));
            gear::upgrade(&mut m, gear::MAIN, "minecraft:knockback", 1);
            let mut events = Vec::new();
            assert!(stab_attack(
                &mut m,
                Who::Mob(2),
                5.0,
                (true, true, false),
                w,
                &mut events
            ));
            powers = events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::Knockback { power, .. } => Some(*power),
                    _ => None,
                })
                .collect();
        });
        if !ran {
            return;
        }
        assert_eq!(powers, vec![f64::from(0.4_f32), 1.25]);
    }

    /// `ItemStack.getDamageSource` of a stab: the stack's `damage_type`
    /// component replaces the spear type for a mob victim and for the
    /// player, and a mob victim's hit is followed by its post-attack event.
    #[test]
    #[ignore = "daily"]
    fn a_stab_reads_the_stacks_damage_type_component() {
        use super::stab_attack;
        use crate::mobs::{DamageKind, MobEvent, Who, world::with_test_world};
        use horizon_core::geometry::Vec3;
        use horizon_core::nbt::Tag;
        use std::sync::Arc;
        let mut out: Vec<String> = Vec::new();
        let ran = with_test_world(&[], |w, types| {
            let mut spear = crate::items::ItemStack::new("minecraft:iron_spear", 1);
            spear.data_mut().set_other(
                "minecraft:damage_type",
                Some(Tag::String("minecraft:generic".into())),
            );
            let mut m = Mob::new(
                1,
                Arc::new(types.types["minecraft:zombie"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            m.extra.set_main_hand_stack(Some(spear));
            let mut events = Vec::new();
            assert!(stab_attack(
                &mut m,
                Who::Mob(2),
                5.0,
                (true, false, false),
                w,
                &mut events
            ));
            for e in &events {
                match e {
                    MobEvent::AttackMob { source, .. } => match source.kind {
                        DamageKind::Named(named) => out.push(named.name.to_owned()),
                        other => out.push(format!("{other:?}")),
                    },
                    MobEvent::StabPostAttack {
                        attacker,
                        target,
                        damage_type,
                    } => {
                        out.push(format!("post {attacker}->{target} {damage_type}"));
                    }
                    _ => {}
                }
            }
            let mut events = Vec::new();
            assert!(stab_attack(
                &mut m,
                Who::Player,
                5.0,
                (true, false, false),
                w,
                &mut events
            ));
            for e in &events {
                if let MobEvent::DamagePlayer { kind, .. } = e {
                    out.push((*kind).to_owned());
                }
            }
        });
        if !ran {
            return;
        }
        assert_eq!(
            out,
            vec![
                "minecraft:generic",
                "post 1->2 minecraft:generic",
                "minecraft:generic",
            ]
        );
    }

    /// `LivingEntity.stabAttack` runs Fire Aspect only when the stab's
    /// damage landed: stabbing the player queues `IgniteIfHit` after the
    /// damage, never the unconditional `Ignite` that would burn a player
    /// whose hit the hurt cooldown refused.
    #[test]
    #[ignore = "daily"]
    fn a_stab_of_the_player_ignites_only_if_the_hit_lands() {
        use super::stab_attack;
        use crate::mobs::{MobEvent, Who, gear, world::with_test_world};
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;
        let mut ignites: Vec<String> = Vec::new();
        let ran = with_test_world(&[], |w, types| {
            let mut m = Mob::new(
                1,
                Arc::new(types.types["minecraft:zombie"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            gear::upgrade(&mut m, gear::MAIN, "minecraft:fire_aspect", 1);
            let mut events = Vec::new();
            assert!(stab_attack(
                &mut m,
                Who::Player,
                5.0,
                (true, false, false),
                w,
                &mut events
            ));
            for e in &events {
                match e {
                    MobEvent::IgniteIfHit(who, seconds) => {
                        ignites.push(format!("if-hit {who:?} {seconds}"));
                    }
                    MobEvent::Ignite(who, seconds) => {
                        ignites.push(format!("unconditional {who:?} {seconds}"));
                    }
                    _ => {}
                }
            }
        });
        if !ran {
            return;
        }
        assert_eq!(ignites, vec!["if-hit Player 4"]);
    }

    /// `LivingEntity.stabAttack` ends with `playAttackSound` when the stab
    /// affected its target: an axolotl's stab sounds its attack, a silent
    /// one's does not, and a zombie's has no override to play. A damaging
    /// stab of a mob leaves the axolotl sound to `mob_hits_mob` (which
    /// plays it when the hit lands), so the stab does not play it twice;
    /// a damaging stab of the player still plays it once here.
    #[test]
    #[ignore = "daily"]
    fn a_stab_plays_the_attackers_attack_sound() {
        use super::stab_attack;
        use crate::mobs::{MobEvent, Who, world::with_test_world};
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;
        let mut heard: Vec<Vec<&'static str>> = Vec::new();
        let ran = with_test_world(&[], |w, types| {
            for (kind, silent, who, deals_damage) in [
                ("minecraft:axolotl", false, Who::Mob(2), false),
                ("minecraft:axolotl", true, Who::Mob(2), false),
                ("minecraft:zombie", false, Who::Mob(2), false),
                ("minecraft:axolotl", false, Who::Mob(2), true),
                ("minecraft:axolotl", false, Who::Player, true),
            ] {
                let mut m = Mob::new(
                    1,
                    Arc::new(types.types[kind].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                m.silent = silent;
                m.extra
                    .set_main_hand_stack(Some(crate::items::ItemStack::new(
                        "minecraft:iron_spear",
                        1,
                    )));
                let mut events = Vec::new();
                assert!(stab_attack(
                    &mut m,
                    who,
                    5.0,
                    (deals_damage, true, false),
                    w,
                    &mut events
                ));
                heard.push(
                    events
                        .iter()
                        .filter_map(|e| match e {
                            MobEvent::Sound(sound, _, volume, pitch)
                                if *volume == 1.0 && *pitch == 1.0 =>
                            {
                                Some(*sound)
                            }
                            _ => None,
                        })
                        .collect(),
                );
            }
        });
        if !ran {
            return;
        }
        assert_eq!(
            heard,
            vec![
                vec!["entity.axolotl.attack"],
                Vec::<&'static str>::new(),
                Vec::<&'static str>::new(),
                Vec::<&'static str>::new(),
                vec!["entity.axolotl.attack"],
            ]
        );
    }

    /// The spear reads of a rider come from its root vehicle, not the mount
    /// it sits on: a zombie on a cow on a zombie horse charges at the horse's
    /// 1.4 with the horse's motion, and no mob on its stack is a stab
    /// candidate, while a bystander still is.
    #[test]
    #[ignore = "daily"]
    fn a_riders_charge_motion_and_candidates_come_from_its_root_vehicle() {
        let items = crate::items::Items::empty();
        let at = |id: u32, species: Species, pos: Vec3| {
            let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
            kind.species = species;
            Mob::new(id, std::sync::Arc::new(kind), pos, 0.0)
        };
        let mut rider = at(1, Species::Zombie, Vec3::ZERO);
        rider.extra.mount = Some(2);
        let mut middle = at(2, Species::Cow, Vec3::ZERO);
        middle.extra.mount = Some(3);
        let mut horse = at(3, Species::ZombieHorse, Vec3::ZERO);
        horse.previous = Vec3::new(-0.5, 0.0, 0.0);
        let mut co_rider = at(5, Species::Cow, Vec3::ZERO);
        co_rider.extra.mount = Some(2);
        let bystander = at(4, Species::Cow, Vec3::new(1.0, 0.0, 0.0));
        let others = [middle, horse, co_rider, bystander]
            .iter()
            .map(|m| m.seen(None, &items))
            .collect::<Vec<_>>();
        assert!(crate::mobs::world::with_test_world(&others, |w, _types| {
            assert_eq!(
                charge_speed_modifier(&rider, w),
                1.4,
                "the root vehicle's chargeSpeedModifier, not the cow's"
            );
            assert_eq!(
                motion(&rider, w, Vec3::new(9.0, 0.0, 0.0)),
                Vec3::new(10.0, 0.0, 0.0),
                "the root vehicle's known speed per second"
            );
            let whos: Vec<Who> = candidates(&rider, w).into_iter().map(|c| c.who).collect();
            assert_eq!(
                whos,
                [Who::Mob(4)],
                "only the bystander is on the stack's outside"
            );
            // The player target obeys the same rule: a player riding the
            // attacker's cow shares its root vehicle and is skipped, one
            // riding the bystander (or unmounted) is a candidate.
            let mut p = crate::mobs::world::test_player(Vec3::ZERO);
            let mut on_stack = w.clone();
            p.passenger = true;
            p.riding_vehicle = Some(2);
            on_stack.player = Some(p.clone());
            let whos: Vec<Who> = candidates(&rider, &on_stack)
                .into_iter()
                .map(|c| c.who)
                .collect();
            assert_eq!(whos, [Who::Mob(4)], "a co-rider player is skipped");
            let mut off_stack = w.clone();
            p.riding_vehicle = Some(4);
            off_stack.player = Some(p);
            let whos: Vec<Who> = candidates(&rider, &off_stack)
                .into_iter()
                .map(|c| c.who)
                .collect();
            assert_eq!(
                whos,
                [Who::Player, Who::Mob(4)],
                "a player on another stack is a candidate"
            );
            // Unmounted, the player's own id is its root: a mob riding the
            // player cannot stab it, the rider on the cow still can.
            let mut unmounted_player = w.clone();
            let mut p = crate::mobs::world::test_player(Vec3::ZERO);
            p.passenger = false;
            unmounted_player.player = Some(p);
            unmounted_player.player_identity = Some(([0; 4], 99));
            let mut on_player = at(8, Species::Zombie, Vec3::ZERO);
            on_player.extra.mount = Some(99);
            let whos: Vec<Who> = candidates(&on_player, &unmounted_player)
                .into_iter()
                .map(|c| c.who)
                .collect();
            assert!(
                !whos.contains(&Who::Player),
                "a mob on the player cannot stab it"
            );
            let whos: Vec<Who> = candidates(&rider, &unmounted_player)
                .into_iter()
                .map(|c| c.who)
                .collect();
            assert!(
                whos.contains(&Who::Player),
                "an unmounted player is a candidate for other mobs"
            );
        }));
        let unmounted = at(1, Species::Zombie, Vec3::ZERO);
        assert!(crate::mobs::world::with_test_world(&others, |w, _types| {
            assert_eq!(charge_speed_modifier(&unmounted, w), 1.0);
        }));
    }

    /// `KineticWeapon.damageEntities` reaches with the held stack's
    /// `attack_range` (`LivingEntity.getAttackRangeWith`): a patch replaces
    /// the builtin spear reach (scaled by its `mob_factor`), and removing
    /// the component falls back to `AttackRange.defaultFor`.
    #[test]
    fn a_mobs_stab_reach_follows_its_stacks_attack_range() {
        let spear = |components: &str| {
            let mut stack = crate::items::ItemStack::new("minecraft:iron_spear", 1);
            let decoded = crate::item_data::command_components(components).unwrap();
            (stack.damage, stack.extra) = crate::item_data::decode_components(Some(&decoded));
            stack
        };
        let reach = |stack: Option<crate::items::ItemStack>| {
            let mut m = spear_zombie();
            m.extra.set_main_hand_stack(stack);
            mob_reach(&m)
        };
        assert_eq!(
            reach(None),
            (
                REACH.min * REACH.mob_factor,
                REACH.max * REACH.mob_factor,
                REACH.hitbox_margin
            ),
            "no stack read: the builtin spear reach times mob_factor"
        );
        assert_eq!(
            reach(Some(spear(
                "[attack_range={min_reach:0.0,max_reach:6.5,hitbox_margin:0.125}]"
            ))),
            (0.0, 6.5, 0.125),
            "a patch to max_reach 6.5 (mob_factor defaults to 1)"
        );
        assert_eq!(
            reach(Some(spear(
                "[attack_range={min_reach:1.0,max_reach:6.5,hitbox_margin:0.25,mob_factor:0.5}]"
            ))),
            (0.5, 3.25, 0.25),
            "a patch scaled by its mob_factor"
        );
        assert_eq!(
            reach(Some(spear("[!minecraft:attack_range]"))),
            (0.0, 3.0, 0.0),
            "removed: AttackRange.defaultFor"
        );
    }

    /// `LivingEntity.stabAttack` on a passenger target: a type in
    /// `#cannot_be_dismounted_by_item_usage` keeps its vehicle while the
    /// damage and the pushes still land; a type outside it is dismounted.
    #[test]
    #[ignore = "daily"]
    fn a_mobs_spear_stab_keeps_an_immune_passenger_mounted() {
        let items = crate::items::Items::empty();
        let target = |immune: bool| {
            let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
            kind.flags.cannot_be_dismounted_by_item_usage = immune;
            let mut m = Mob::new(2, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
            m.extra.mount = Some(99);
            m.seen(None, &items)
        };
        for immune in [true, false] {
            let others = [target(immune)];
            assert!(crate::mobs::world::with_test_world(&others, |w, _types| {
                let mut attacker =
                    Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
                let mut events = Vec::new();
                let affected = stab_attack(
                    &mut attacker,
                    Who::Mob(2),
                    3.0,
                    (true, true, true),
                    w,
                    &mut events,
                );
                assert!(affected, "immune={immune}");
                assert!(
                    events.iter().any(|e| matches!(
                        e,
                        MobEvent::AttackMob { target: 2, amount, .. } if *amount == 3.0
                    )),
                    "the damage lands, immune={immune}: {events:?}"
                );
                assert!(
                    events.iter().any(|e| matches!(
                        e,
                        MobEvent::Knockback {
                            target: Who::Mob(2),
                            ..
                        }
                    )),
                    "the knockback lands, immune={immune}: {events:?}"
                );
                let dismounted = events.iter().any(|e| {
                    matches!(
                        e,
                        MobEvent::StabDismount {
                            target: Who::Mob(2)
                        }
                    )
                });
                assert_eq!(dismounted, !immune, "immune={immune}: {events:?}");
            }));
        }
    }

    /// The counters a mod's `living_set_item_use_remaining` leaves a 72000
    /// tick use at (remaining `i32::MIN`, `i32::MAX`, 0 and -5): the next
    /// ticks count on without overflowing, and the use keeps running.
    #[test]
    fn a_use_counter_at_any_value_a_mod_sets_survives_the_next_ticks() {
        for counter in [i32::MAX, 1, 72_001, 72_006, i32::MAX - 1] {
            let mut m = spear_zombie();
            assert!(start_using_item(&mut m, false));
            m.extra.using_item = counter;
            for tick in 1..=3 {
                count_use_tick(&mut m);
                assert!(is_using_item(&m), "{counter} tick {tick}");
                assert_eq!(
                    m.extra.using_item,
                    counter.saturating_add(tick),
                    "{counter} tick {tick}"
                );
            }
        }
    }

    /// `PiercingWeapon.canHitEntity`: a mob's stab candidates exclude a mob
    /// invulnerable to a piercing weapon and a player it covers, entirely.
    #[test]
    #[ignore = "daily"]
    fn stab_candidates_skip_invulnerable_targets() {
        let items = crate::items::Items::empty();
        let kind = crate::mobs::sensor_scan_tests::kind;
        let mut invulnerable = Mob::new(2, kind(), Vec3::new(1.0, 0.0, 0.0), 0.0);
        invulnerable.invulnerable_flag = true;
        let bystander = Mob::new(3, kind(), Vec3::new(-1.0, 0.0, 0.0), 0.0);
        let others = vec![
            invulnerable.seen(None, &items),
            bystander.seen(None, &items),
        ];
        let attacker = spear_zombie();
        let whos = |w: &crate::mobs::MobWorld<'_>| {
            candidates(&attacker, w)
                .into_iter()
                .map(|c| c.who)
                .collect::<Vec<Who>>()
        };
        assert!(crate::mobs::world::with_test_world(&others, |w, _types| {
            assert_eq!(whos(w), [Who::Mob(3)], "the flagged mob is no candidate");
            let mut player = crate::mobs::world::test_player(Vec3::ZERO);
            player.entity_invulnerable = true;
            let mut covered = w.clone();
            covered.player = Some(player);
            assert_eq!(
                whos(&covered),
                [Who::Mob(3)],
                "a covered player is no candidate"
            );
            let mut covered = w.clone();
            covered.player = Some(crate::mobs::world::test_player(Vec3::ZERO));
            assert_eq!(
                whos(&covered),
                [Who::Player, Who::Mob(3)],
                "an uncovered player is a candidate"
            );
        }));
    }
}
