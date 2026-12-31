//! LivingEntity.aiStep / Mob.aiStep: movement, pushing, fall-flying, water/sun hurt, and ageable ticking.
use super::{
    Family,
    block_contact::walk_and_freeze,
    breathing::in_rain,
    family,
    feeding::{can_age_up, make_age_locked_particle},
    freezing::in_powder_snow,
    glide::update_fall_flying,
    is_monster,
    server_step::species_ai_step,
};
use crate::health::DamageLevel;
use crate::mobs::{
    Damage, DamageKind, Mob, MobEvent, MobWorld, Species, Who, aquatic,
    push::{Cap, Verdict, root_vehicle},
};
use horizon_core::{geometry::Vec3, jmath::Floor, random::RandomSource};

/// `AgeableMob.ageBoundaryReached` for a baby that was just aged: the game checks
/// the vehicle of one that grew up on it (`Game::leave_outgrown_boat`).
pub(super) fn grew_up_aboard(m: &Mob, events: &mut Vec<MobEvent>) {
    if !m.is_baby() && m.extra.mount.is_some() {
        events.push(MobEvent::GrewUpAboard { mob: m.id });
    }
}
/// `AgeableMob.aiStep` then `Animal.aiStep`, in that order on both the normal
/// and NoAI paths. The common adult case (age 0, no love, no particle timer)
/// is a no-op in both halves whatever the species or liveness -- `canAgeUp`
/// needs a baby and the breeding pause needs a positive age -- so it returns
/// before either species test; everything else runs the steps unchanged.
pub(super) fn ageable_animal_step(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if m.extra.forced_age_timer == 0
        && m.extra.age == 0
        && m.extra.in_love == 0
        && m.extra.age_lock_particle_timer == 0
    {
        return;
    }
    // AgeableMob.aiStep: a forced age-up's particles (`sendParticles`, so the
    // players are sent them), then the age.
    if m.extra.forced_age_timer > 0 {
        if m.extra.forced_age_timer % 4 == 0 {
            let (w, h) = (f64::from(m.width()), f64::from(m.height()));
            let r = &mut m.random;
            let x = m.position.x + w * (2.0 * r.next_double() - 1.0);
            let y = m.position.y + h * r.next_double() + 0.5;
            let z = m.position.z + w * (2.0 * r.next_double() - 1.0);
            // sendParticles(HAPPY_VILLAGER, x, y, z, 1, 0, 0, 0, 0): exactly there, at rest.
            events.push(MobEvent::LevelParticles {
                kind: "happy_villager",
                at: [x, y, z],
                spread: [0.0; 3],
                speed: 0.0,
                count: 1,
            });
        }
        m.extra.forced_age_timer -= 1;
    }
    // AgeableMob.aiStep: an age counts only for its subclasses (a tadpole
    // counts its own age up, a zombie's baby age never moves). `canAgeUp`:
    // a baby grows unless an age lock holds it; a breeding pause counts down.
    let ageable = crate::mobs::finalize::ageable(m.species());
    if m.alive() && ageable {
        if can_age_up(m) {
            let (bw, bh, _) = m.dims();
            // AgeableMob.setAge(getAge() + 1): the crossing is where a species'
            // ageBoundaryReached runs (a goat's and a hoglin's attack damage, a
            // sulfur cube's size), which the age write used to skip.
            let next = m.extra.age + 1;
            crate::mobs::finalize::set_age(m, next, Some(w));
            // setAge at the age boundary: refreshDimensions.
            if m.extra.age >= 0 {
                m.refresh_dimensions_after(w, bw, bh);
                grew_up_aboard(m, events);
                if m.species() == Species::Villager {
                    crate::mobs::villager_brain::age_boundary_reached(m, w, level, events);
                }
                // Turtle.ageBoundaryReached: a grown turtle drops a scute.
                if m.species() == Species::Turtle {
                    events.push(MobEvent::GiftLoot {
                        mob: m.id,
                        table: "minecraft:gameplay/turtle_grow",
                        at: [m.position.x, m.position.y, m.position.z],
                    });
                }
            }
        } else if m.extra.age > 0 {
            m.extra.age -= 1;
        }
    }
    if ageable {
        make_age_locked_particle(m, events);
    }
    // Animal.aiStep: age-based love clearing and countdown, after the age step.
    if m.alive() {
        if m.extra.age != 0 {
            m.extra.in_love = 0;
        }
        if m.extra.in_love > 0 {
            m.extra.in_love -= 1;
            if m.extra.in_love % 10 == 0 {
                // The heart's speed and getRandomX/Y/Z, drawn even on the server.
                let (w, h) = (f64::from(m.width()), f64::from(m.height()));
                let r = &mut m.random;
                let velocity = [
                    r.next_gaussian() * 0.02,
                    r.next_gaussian() * 0.02,
                    r.next_gaussian() * 0.02,
                ];
                let x = m.position.x + w * (2.0 * r.next_double() - 1.0);
                let y = m.position.y + h * r.next_double() + 0.5;
                let z = m.position.z + w * (2.0 * r.next_double() - 1.0);
                events.push(MobEvent::ParticleAt {
                    kind: "heart",
                    at: [x, y, z],
                    velocity,
                });
            }
        }
    }
}

/// `LivingEntity.tick` after `aiStep`: the glide's tick count.
pub(super) fn count_fall_fly_ticks(m: &mut Mob) {
    m.extra.fall_fly_ticks = if m.extra.fall_flying {
        m.extra.fall_fly_ticks + 1
    } else {
        0
    };
}

/// `LivingEntity.aiStep`: both flight effects discard accumulated fall before
/// travel, even when NoAI skips the server AI step.
pub(super) fn reset_effect_fall_distance(m: &mut Mob) {
    if m.has_effect("minecraft:slow_falling") || m.has_effect("minecraft:levitation") {
        m.fall_distance = 0.0;
    }
}

/// `Witch.aiStep` before `super.aiStep()`, with or without AI (NoAI only
/// skips `serverAiStep` and travel inside `LivingEntity.aiStep`).
pub(super) fn witch_ai_step(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if m.species() == Species::Witch {
        let far = m
            .target_info(w)
            .is_some_and(|t| t.position.distance_squared(m.position) > 121.0);
        crate::mobs::witch::ai_step(m, w.loop_context, events, far);
    }
}

/// A `NoAI` mob whose navigation ticks: `PathNavigation.tick`, the move, look and jump controls,
/// and the travel they drive. Neither the goals nor the brains run, so only a path or move a mod
/// issued is followed.
pub(super) fn no_ai_navigation_step(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    m.ai.xxa *= 0.98;
    m.ai.zza *= 0.98;
    crate::mobs::dab::navigation_and_controls(m, w, events);
    m.handle_jumping(w);
    let input = Vec3::new(
        f64::from(m.ai.xxa),
        f64::from(m.ai.yya),
        f64::from(m.ai.zza),
    );
    m.travel(w, level, input, events);
    hurt_teleports(m, w, events);
}

/// LivingEntity.aiStep (and Mob/AgeableMob/Animal additions).
pub(super) fn ai_step(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if m.species() == Species::Parrot {
        crate::mobs::parrot::ai_step(m, w, level.random(), events);
    }
    witch_ai_step(m, w, events);
    if m.species() == Species::Fox {
        crate::mobs::fox::pre_ai_step(m);
    }
    // Blaze.aiStep slows the fall before super.aiStep(), so before travel.
    if m.species() == Species::Blaze {
        crate::mobs::nether::blaze_ai_step(m);
    }
    // AbstractFish.aiStep flops out-of-water fish and tadpoles before
    // super.aiStep(), so before travel.
    if family(m.species()) == Family::Aquatic {
        aquatic::pre_ai_step(m, events);
    }
    // AbstractHorse.aiStep: the tail swishes now and then (moveTail).
    if crate::mobs::equine::is_equine(m.species()) {
        crate::mobs::equine::tail_tick(m);
    }
    // Monster.aiStep: updateNoActionTime (Raider: always +2).
    if is_monster(m.species())
        && (crate::mobs::raider::is_raider(m.species())
            || crate::mobs::hostile::magic_value(m, w) > 0.5)
    {
        // A Java `int`: past `i32::MAX` it wraps, as there.
        m.ai.no_action_time = m.ai.no_action_time.wrapping_add(2);
    }
    if crate::mobs::creaking::is_creaking(m) {
        crate::mobs::creaking::update(m, w, events);
    }
    if m.ai.no_jump_delay > 0 {
        m.ai.no_jump_delay -= 1;
    }
    drop_tiny_motion(m);
    m.ai.xxa *= 0.98;
    m.ai.zza *= 0.98;
    // LivingEntity.isImmobile, no serverAiStep or input: a stunned ravager, a rearing horse, a paused mob.
    let paused = crate::mobs::ai_pause::hold(m, w);
    let immobile = paused
        || (m.species() == Species::Ravager && crate::mobs::ravager::immobile(m))
        || crate::mobs::equine::immobile(m)
        || m.species() == Species::Mannequin;
    if m.species() == Species::PiglinBrute && m.alive() {
        crate::mobs::piglin::before_goals(m, w, level.random(), events);
    }
    // `LivingEntity.applyInput` runs before the `isImmobile` zeroing, and a
    // controlled mount's step only takes its rider's input (`serverAiStep`
    // returns there), so it still steps while eating or rearing — but a
    // mod-paused mount is no exception: its step is held and the inputs
    // zeroed (`ai_pause`), rider or none.
    if m.alive() && (!immobile || (crate::mobs::equine::controlled(m) && !paused)) {
        crate::mobs::dab::step(m, w, level, events);
    } else {
        m.ai.jumping = false;
        m.ai.xxa = 0.0;
        m.ai.zza = 0.0;
    }
    m.handle_jumping(w);
    let input = Vec3::new(
        f64::from(m.ai.xxa),
        f64::from(m.ai.yya),
        f64::from(m.ai.zza),
    );
    let ridden = m.alive() && !paused && crate::mobs::equine::controlled(m);
    update_fall_flying(m, w, events);
    reset_effect_fall_distance(m);
    if crate::mobs::equine::moved_by_client(m) {
        // LivingEntity.travelRidden: the rider's client moves it
        // (handleMoveVehicle), so the server only stops it.
        m.velocity = Vec3::ZERO;
    } else if !(m.species() == Species::Mannequin && m.extra.immovable) {
        // Mannequin.isEffectiveAi: an immovable one never travels.
        m.travel(w, level, input, events);
        // A fall's hurt (checkFallDamage) teleports at once.
        hurt_teleports(m, w, events);
    }
    if ridden {
        crate::mobs::equine::drop_ridden_input(m);
    }
    // LivingEntity.aiStep: applyEffectsFromBlocks and freezing follow travel,
    // before pushEntities (cramming) and the water hurt.
    walk_and_freeze(m, w, level, events);
    push_entities(m, w, level, events);
    hurt_by_water(m, w, level, events);
    // Spider.tick: climbing while pressed against a wall.
    if m.kind.flags.climber {
        m.climbing = m.horizontal_collision;
    }
    ageable_animal_step(m, w, level, events);
    burn_undead(m, w, events);
    species_ai_step(m, w, level, events);
}
/// The end of `LivingEntity.aiStep`: a mob that water hurts (an enderman, a
/// blaze, a snow golem) takes 1 drowning damage in water or rain
/// (`isSensitiveToWater`, `isInWaterOrRain`). An enderman's teleport is part of
/// that hurt (`Enderman.hurtServer`), so it happens now, not next tick.
pub(super) fn hurt_by_water(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if m.kind.flags.water_sensitive && (m.fluids.in_water || in_rain(m, w)) {
        m.damage(level, 1.0, Damage::of(DamageKind::Drown));
        hurt_teleports(m, w, events);
    }
}
/// A hurt the mob's own tick deals (`Entity.baseTick`, `tickEffects`, a
/// block's touch, cramming), with the teleport `Enderman.hurtServer` or
/// `Shulker.hurtServer` makes inside it: a second hurt of the same tick draws
/// after the first one's teleport and sees where it landed.
#[cfg(test)]
pub(super) fn hurt(
    m: &mut Mob,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
    amount: f32,
    source: Damage,
) {
    m.damage(
        &mut crate::health::TestLevel::new(0).level(),
        amount,
        source,
    );
    hurt_teleports(m, w, events);
}
/// The teleport `Enderman.hurtServer` or `Shulker.hurtServer` makes inside a
/// hurt, after the hurt's sound; with or without AI.
pub(super) fn hurt_teleports(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if m.species() == Species::Enderman && m.extra.counter2 > 0 {
        events.append(&mut m.outbox);
        crate::mobs::enderman::run_pending_teleports(m, w, events);
    }
    if m.species() == Species::Shulker && m.extra.flag {
        events.append(&mut m.outbox);
        crate::mobs::shulker::hurt_teleport(m, w, events);
    }
}
impl Mob {
    /// LivingEntity.isPushable (and the push it takes from `Entity.push(Entity)`):
    /// a mob whose position is not entity-ticking is refused first (mobs
    /// never override `isAlwaysTicking`), bats and shulkers are never moved
    /// by others, nor is a mob on a climbable block (`onClimbable`, cached
    /// by the last tick) unless its own `isPushable` says otherwise
    /// (`Parrot.isPushable` is a plain true), nor a ridden horse
    /// (`AbstractHorse.isPushable` is `!isVehicle`). The ticking gate is
    /// LivingEntity's own. Parrot, AbstractHorse and a content type with a
    /// constant `is_pushable` bypass it. Creaking and Warden call super.
    pub fn pushable(&self) -> bool {
        let declared = self.kind.flags.is_pushable;
        self.alive()
            && (self.entity_ticking
                || self.species() == Species::Parrot
                || crate::mobs::equine::is_equine(self.species())
                || declared.is_some())
            && declared.unwrap_or_else(|| {
                !matches!(self.species(), Species::Bat | Species::Shulker)
                    && (!self.on_climbable || self.species() == Species::Parrot)
                    && (self.species() != Species::Creaking
                        || crate::mobs::creaking::can_move(self))
                    && (self.species() != Species::Warden
                        || !crate::mobs::warden::digging_or_emerging(self))
                    && !(crate::mobs::equine::is_equine(self.species())
                        && crate::mobs::equine::is_vehicle(self))
            })
    }
}
/// LivingEntity.onClimbable for the pusher (Spider.onClimbable: climbing a wall).
pub(super) fn on_climbable(m: &Mob, w: &MobWorld) -> bool {
    m.on_climbable(w)
}
/// `LivingEntity.aiStep`, with or without AI: a mob's motion below 0.003 on an
/// axis stops.
pub(super) fn drop_tiny_motion(m: &mut Mob) {
    let v = m.velocity;
    m.velocity = Vec3::new(
        if v.x.abs() < 0.003 { 0.0 } else { v.x },
        if v.y.abs() < 0.003 { 0.0 } else { v.y },
        if v.z.abs() < 0.003 { 0.0 } else { v.z },
    );
}
/// LivingEntity.pushEntities: every pushable entity overlapping the box is
/// pushed apart from this one (`doPush(e)` = `e.push(this)`); pushes of other
/// mobs are `Push` events their tick picks up.
pub(in crate::mobs) fn push_entities(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    m.on_climbable = on_climbable(m, w);
    if m.species() == Species::Bat {
        return;
    }
    let bounds = m.bounds();
    // The pusher's own isPushable and isVehicle, checked by `e.push(this)` before moving it.
    let self_pushable = m.pushable() && !crate::mobs::equine::is_vehicle(m);
    // Each passenger with whether it shares this one's root vehicle.
    let mut targets = crate::mobs::world::take_push_targets();
    if let Some(p) = w.selected_player()
        // Entity.push: passengers of the same vehicle never push each other.
        && m.rider.is_none()
        && p.alive
        && !p.spectator
        // EntitySelector.pushableBy asks isPushable: a climbing player is left
        // out, and `doPush` then gives neither of the pair a push.
        && !p.on_climbable
        && p.bounds.intersects(bounds)
    {
        targets.push((
            Who::Player,
            p.position,
            p.passenger,
            false,
            false,
            p.sleeping,
        ));
    }
    // The pusher's root vehicle, walked only for a candidate it could
    // share: most push queries meet nobody, and the walk reads the
    // snapshot by id for every link of a ridden stack.
    let mut root: Option<u32> = None;
    for o in w.others_touching(bounds) {
        if o.id != m.id && o.alive && o.pushable && o.bounds.intersects(bounds) {
            let root = *root.get_or_insert_with(|| root_vehicle(w, m.id, m.extra.mount));
            // `root_vehicle` of an unmounted mob is the mob itself.
            let same = match o.vehicle {
                None => o.id == root,
                Some(_) => root_vehicle(w, o.id, o.vehicle) == root,
            };
            targets.push((
                Who::Mob(o.id),
                o.position,
                o.passenger,
                same,
                o.is_vehicle,
                o.sleeping,
            ));
        }
    }
    // EntitySelector.pushableBy(this): the teams' collision rules. With no
    // team on either side every target passes (`pushable_by(None, None, ..)`),
    // so the retain -- a hash lookup per target -- is skipped whole.
    if !targets.is_empty() && (w.teams.player.is_some() || !w.teams.mobs.is_empty()) {
        let own = w.teams.of(Who::Mob(m.id));
        targets.retain(|(who, ..)| crate::scoreboard::pushable_by(own, w.teams.of(*who), true));
    }
    // Cramming: a quarter of the ticks spent with `maxEntityCramming` or more
    // others around that are not riding anything hurts it by 6. Boats and
    // minecarts are among them, the one it rides too; each makes its push where
    // it ticks, so they are no targets here.
    let limit = usize::try_from(w.max_entity_cramming).unwrap_or(0);
    let vehicles = |riding_too: bool| {
        let Some(v) = w.vehicles else {
            return 0;
        };
        // The search is skipped while all of them together would not fill the crowd.
        if limit == 0 || targets.len() + v.len() < limit {
            return 0;
        }
        let own = w.teams.of(Who::Mob(m.id));
        v.count_in(bounds, limit, |id, rides| {
            (riding_too || !rides)
                && crate::scoreboard::pushable_by(own, w.teams.of(Who::Mob(id)), true)
        })
    };
    if limit > 0
        && targets.len() + vehicles(true) >= limit
        && m.random.next_int_bound(4).unwrap_or(1) == 0
        && targets.iter().filter(|t| !t.2).count() + vehicles(false) >= limit
    {
        m.damage(level, 6.0, Damage::of(DamageKind::Cramming));
        hurt_teleports(m, w, events);
    }
    // An empty doPush suppresses the contact effects (including Warden anger)
    // and both impulses for this turn only. Cramming above still sees the crowd.
    if m.kind.flags.skip_do_push {
        crate::mobs::world::give_push_targets(targets);
        return;
    }
    // The server's collision cap, after the cramming check above, which counts every entity.
    let mut cap = Cap::new(m, w);
    let species = m.species();
    for &(who, at, _, same, vehicle, sleeping) in &targets {
        match cap.check(who, w) {
            Verdict::Push => {}
            Verdict::Skip => continue,
            Verdict::Stop => break,
        }
        // Warden.doPush: touching it angers it, then the push itself.
        if species == Species::Warden {
            crate::mobs::warden::do_push(m, w, who, events);
        }
        // IronGolem.doPush: a monster that is not a creeper becomes its target
        // one time in 20, and the draw is made for those alone, then the push.
        if species == Species::IronGolem
            && let Who::Mob(id) = who
            && w.seen(id).is_some_and(crate::mobs::golem::golem_prey)
            && m.random.next_int_bound(20).unwrap_or(1) == 0
        {
            m.set_ai_target(w, Some(who));
        }
        // doPush calls the other living entity's push; sleeping vetoes both impulses.
        // A mob's flag is the snapshot's, read when the target was taken; the
        // player's is read here, as before: a cramming hurt above may have
        // switched the selected player since the targets were taken.
        let sleeping = match who {
            Who::Player => w.selected_player().is_some_and(|p| p.sleeping),
            Who::Mob(_) => sleeping,
        };
        if sleeping {
            continue;
        }
        // Entity.push: passengers of the same vehicle (a rider and its mount
        // among them) never push each other.
        if same {
            continue;
        }
        // Entity.push(Entity) with `this` the other entity.
        let (mut xa, mut za) = (m.position.x - at.x, m.position.z - at.z);
        let mut dd = xa.abs().max(za.abs());
        if dd < f64::from(0.01_f32) {
            continue;
        }
        dd = dd.sqrt();
        xa /= dd;
        za /= dd;
        let pow = (1.0 / dd).min(1.0);
        xa *= pow;
        za *= pow;
        xa *= f64::from(0.05_f32);
        za *= f64::from(0.05_f32);
        // A guest's server-side push never reaches its client (ServerPlayer
        // motion is synced only when hurt): its client pushes it itself.
        if !vehicle && (who != Who::Player || w.selected_player().is_none_or(|p| !p.remote)) {
            events.push(w.route_player_event(MobEvent::Push {
                target: who,
                velocity: [-xa, 0.0, -za],
            }));
        }
        if self_pushable {
            m.velocity = Vec3::new(m.velocity.x + xa, m.velocity.y, m.velocity.z + za);
        }
        cap.record(m, who);
    }
    crate::mobs::world::give_push_targets(targets);
}
/// `Mob.aiStep` -> `Mob.burnUndead`: a mob whose type is in
/// `#minecraft:burn_in_daylight`, as the world's packs bind it (a data pack
/// adds or removes types), burns in daylight. It runs with or without AI
/// (`NoAI` only skips `serverAiStep`).
pub(super) fn burn_undead(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    // `sun_burn_tick` refuses at once when monsters do not burn (night, a
    // fixed-time dimension), so the tag lookup below is too.
    if !m.alive() || !w.monsters_burn {
        return;
    }
    if w.entity_type_is("minecraft:burn_in_daylight", &m.kind.id) && sun_burn_tick(m, w) {
        if m.item_by_slot(m.sun_protection_slot()).is_some() {
            events.push(MobEvent::SunProtectionWear { mob: m.id });
        } else {
            m.ignite_for_ticks(160);
        }
    }
}
pub(super) fn sun_burn_tick(m: &mut Mob, w: &MobWorld) -> bool {
    // Mob.isSunBurnTick: the monsters_burn attribute, not the sky darkness.
    if !w.monsters_burn {
        return false;
    }
    let (x, y, z) = (
        m.position.x.floor_i32(),
        m.eye_y().floor_i32(),
        m.position.z.floor_i32(),
    );
    let (br, sees_sky) = w.brightness_and_can_see_sky(x, y, z);
    // Not `br <= 0.5`: NaN brightness (an extreme `ambient_light`) must also
    // reject here, with no RNG draw, as `br > 0.5 && ...` did before.
    if br.partial_cmp(&0.5) != Some(std::cmp::Ordering::Greater) {
        return false;
    }
    // The draw vanilla makes exactly when the light is bright enough. The
    // wet tests after it are pure world reads (rain probes, the powder-snow
    // block scan) with no draws of their own, so asking them only when the
    // light and the draw pass changes no observable result.
    if m.random.next_float() * 30.0 >= (br - 0.4) * 2.0 {
        return false;
    }
    let wet = m.fluids.in_water || in_rain(m, w) || in_powder_snow(m, w) || m.was_in_powder_snow;
    !wet && sees_sky
}
