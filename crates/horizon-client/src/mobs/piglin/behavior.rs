use super::*;

/// `PiglinAi.getAvoidTarget`: the avoid target while the memory is there.
pub fn avoid_target(m: &Mob) -> Option<Who> {
    m.extra.piglin.avoid.map(|a| a.who)
}
/// `Brain.setMemoryWithExpiry`: `AVOID_TARGET` for `ticks` more ticks.
pub(super) fn remember_avoid(m: &mut Mob, who: Who, at: Vec3, ticks: i32) {
    let mut ttl = Ttl::default();
    ttl.set(ticks);
    m.extra.piglin.avoid = Some(AvoidTarget { who, at, ttl });
}
/// `TimeUtil.rangeOfSeconds(5, 7)` of `PiglinAi.AVOID_ZOMBIFIED_DURATION` and
/// `BABY_AVOID_NEMESIS_DURATION`, sampled from the level random.
pub(super) fn avoid_duration(lr: &mut LevelRandom) -> i32 {
    lr.next_int_between_inclusive(100, 140).unwrap_or(100)
}
/// `PiglinAi.isNearZombified`: the nearest visible zombified piglin or zoglin
/// when it is closer than 6 blocks, and where it stands.
pub(super) fn near_zombified(m: &Mob, w: &MobWorld) -> Option<(Who, Vec3)> {
    let who = m.extra.piglin.zombified?;
    let at = w.target_info(who)?.position;
    (m.distance_sqr(at) < 36.0).then_some((who, at))
}
/// `PiglinAi.babyAvoidNemesis` and `PiglinAi.avoidZombified`: the core
/// activity's `CopyMemoryWithExpiry` into `AVOID_TARGET`. A baby avoids a
/// wither skeleton or wither it sees, anyone a zombified piglin or zoglin
/// that is near. Both require the destination memory to be absent: only
/// the first successful copy draws an expiry from the level random.
pub(super) fn copy_to_avoid(m: &mut Mob, cx: &mut Cx) {
    if m.extra.piglin.avoid.is_some() {
        return;
    }
    if m.is_baby()
        && let Some(who) = m.extra.piglin.nemesis
        && let Some(p) = cx.w.target_info(who)
    {
        let ticks = avoid_duration(cx.level.random());
        remember_avoid(m, who, p.position, ticks);
    } else if let Some((who, at)) = near_zombified(m, cx.w) {
        let ticks = avoid_duration(cx.level.random());
        remember_avoid(m, who, at, ticks);
    }
}
/// `SetEntityLookTargetSometimes.Ticker.tickDownAndCheck`: with nothing left
/// to wait for, draw the next wait from `interval` and say no; otherwise
/// count down and say yes when it reaches nothing.
pub(super) fn tick_down_and_check(
    wait: &mut i32,
    lr: &mut LevelRandom,
    interval: (i32, i32),
) -> bool {
    if *wait == 0 {
        *wait = lr
            .next_int_between_inclusive(interval.0, interval.1)
            .unwrap_or(interval.0)
            - 1;
        false
    } else {
        *wait -= 1;
        *wait == 0
    }
}
/// `PiglinAi.babySometimesRideBabyHoglin`: the idle activity's
/// `CopyMemoryWithExpiry` of the nearest baby hoglin it sees into
/// `RIDE_TARGET` for 10 to 30 seconds. It asks only while the target is
/// empty, and a baby's ticker lets it through once every 10 to 40 seconds
/// of asking (`RIDE_START_INTERVAL`, `RIDE_DURATION`, both drawn from the
/// level random).
pub(super) fn baby_sometimes_ride_baby_hoglin(m: &mut Mob, cx: &mut Cx) {
    let b = &m.extra.piglin;
    let Some(hoglin) = b.baby_hoglin else { return };
    if b.ride.is_some() || !m.is_baby() {
        return;
    }
    if !tick_down_and_check(&mut m.extra.piglin.ride_wait, cx.level.random(), (200, 800)) {
        return;
    }
    let ticks = cx
        .level
        .random()
        .next_int_between_inclusive(200, 600)
        .unwrap_or(200);
    let mut ttl = Ttl::default();
    ttl.set(ticks);
    m.extra.piglin.ride = Some(RideTarget {
        vehicle: hoglin,
        ttl,
        aimed: None,
    });
}
/// `PiglinAi.SPEED_MULTIPLIER_WHEN_MOUNTING`.
pub(super) const MOUNTING_SPEED: f64 = 0.8;
/// The block under `at` (`BlockPos.containing`).
pub(super) fn block_of(at: Vec3) -> [i32; 3] {
    [
        at.x.floor() as i32,
        at.y.floor() as i32,
        at.z.floor() as i32,
    ]
}
/// `Mount.create`: with no walk under way and a `RIDE_TARGET`, a piglin that
/// is not a passenger already boards the ride target once it is closer than a
/// block (`startRiding`), and otherwise looks at it and walks to it at 0.8
/// (`WalkTarget` on an `EntityTracker`). `MoveToTargetSink` carries the walk:
/// it ends once the target's block is a block away (`reachedTarget`) and aims
/// again when that block has moved more than 2 blocks.
pub(super) fn mount(m: &mut Mob, cx: &mut Cx) {
    if m.extra.mount.is_some() {
        return;
    }
    let Some(ride) = m.extra.piglin.ride else {
        return;
    };
    let Some((at, eye_y)) = cx.w.seen(ride.vehicle).map(|s| (s.position, s.eye_y)) else {
        return;
    };
    let target = block_of(at);
    let here = block_of(m.position);
    let reached = (0..3).map(|i| (target[i] - here[i]).abs()).sum::<i32>() <= 1;
    if !m.ai.nav.is_done() {
        let moved = ride.aimed.is_none_or(|a| {
            (0..3)
                .map(|i| i64::from(target[i] - a[i]).pow(2))
                .sum::<i64>()
                > 4
        });
        if reached {
            m.nav_stop();
        } else if moved {
            aim_at_ride_target(m, cx, at);
        }
        return;
    }
    if m.distance_sqr(at) < 1.0 {
        cx.events.push(MobEvent::StartRiding {
            rider: m.id,
            vehicle: ride.vehicle,
        });
        return;
    }
    m.look_at([at.x, eye_y, at.z]);
    if !reached {
        aim_at_ride_target(m, cx, at);
    }
}
/// `MoveToTargetSink.tryComputePath` to the block the ride target stands in:
/// a path there at `SPEED_MULTIPLIER_WHEN_MOUNTING`, remembering where it was
/// aimed.
pub(super) fn aim_at_ride_target(m: &mut Mob, cx: &mut Cx, at: Vec3) {
    if m.nav_move_to_entity(cx.w, [at.x, at.y, at.z], 0, MOUNTING_SPEED)
        && let Some(r) = m.extra.piglin.ride.as_mut()
    {
        r.aimed = Some(block_of(at));
    }
}
/// `PiglinAi.wantsToStopRiding`: a piglin wants off a mob that is not a baby
/// or not alive any more, when it was hurt recently, or when it is a piglin
/// that is not riding anything itself. (`wasHurtRecently` of the mob it rides
/// is `HURT_BY` in that mob's brain, which a hoglin's does not have.)
pub(super) fn wants_to_stop_riding(m: &Mob, vehicle: &Seen) -> bool {
    !vehicle.baby
        || !vehicle.alive
        || m.extra.piglin.hurt
        || vehicle.hurt_recently
        || (vehicle.species == Species::Piglin && !vehicle.passenger)
}
/// `DismountOrSkipMounting.create(8, wantsToStopRiding)`: the vehicle it sits
/// on, or else the ride target, stays only while it is alive, closer than 8
/// blocks and the piglin does not want off it; if not, the piglin gets off
/// and forgets the ride target. A vehicle gone from the level counts as dead.
pub(super) fn dismount_or_skip_mounting(m: &mut Mob, w: &MobWorld) {
    let Some(vehicle) = m.extra.mount.or(m.extra.piglin.ride.map(|r| r.vehicle)) else {
        return;
    };
    let keep = match w.seen(vehicle) {
        Some(s) => s.alive && m.distance_sqr(s.position) < 64.0 && !wants_to_stop_riding(m, s),
        None => false,
    };
    if keep {
        return;
    }
    dismount(m, w);
    m.extra.piglin.ride = None;
}
/// `LivingEntity.stopRiding`: get off the vehicle, onto the spot its own
/// `getDismountLocationForPassenger` finds (a strider's lava-avoiding
/// search, a horse's sides, an animal's ring of blocks).
pub(super) fn dismount(m: &mut Mob, w: &MobWorld) {
    let Some(vehicle) = m.extra.mount else { return };
    let at = w.seen(vehicle).map(|s| {
        crate::mobs::riders::dismount_location(
            w,
            s,
            m.width(),
            m.height(),
            m.yaw,
            m.main_arm_left(),
        )
    });
    crate::mobs::riders::stop_riding(m, at);
}
/// `HoglinAi.piglinsOutnumberHoglins`: an adult hoglin counts itself and
/// sees more adult piglins than hoglins.
pub fn piglins_outnumber_hoglins(m: &Mob) -> bool {
    !m.is_baby() && m.extra.piglin.piglins > m.extra.piglin.hoglins + 1
}
/// `PiglinAi.hoglinsOutnumberPiglins`: a piglin counts itself and sees more
/// adult hoglins than adult piglins.
pub fn hoglins_outnumber_piglins(m: &Mob) -> bool {
    m.extra.piglin.hoglins > m.extra.piglin.piglins + 1
}
/// `HoglinAi.wantsToStopFleeing` and `PiglinAi.wantsToStopFleeing`: the
/// retreat activity's `EraseMemoryIf`. A hoglin stops once it is an adult
/// and piglins no longer outnumber hoglins; a piglin once the hoglins it
/// avoids no longer outnumber piglins, or the zombified mob it avoids is not
/// the nearest one it sees any more. Any other avoid target waits out its
/// expiry.
pub(super) fn wants_to_stop_fleeing(m: &Mob, w: &MobWorld) -> bool {
    let b = &m.extra.piglin;
    let Some(a) = b.avoid else { return true };
    if m.species() == Species::Hoglin {
        return !m.is_baby() && !piglins_outnumber_hoglins(m);
    }
    match species_of(w, a.who) {
        Some(Species::Hoglin) => !hoglins_outnumber_piglins(m),
        Some(Species::ZombifiedPiglin | Species::Zoglin) => b.zombified != Some(a.who),
        _ => false,
    }
}
/// `PiglinAi.RETREAT_DURATION` and `HoglinAi.RETREAT_DURATION`:
/// `TimeUtil.rangeOfSeconds(5, 20)`, sampled from the level random.
pub(super) fn retreat_duration(lr: &mut LevelRandom) -> i32 {
    lr.next_int_between_inclusive(100, 400).unwrap_or(100)
}
/// `PiglinAi.dontKillAnyMoreHoglinsForAWhile`: `TIME_BETWEEN_HUNTS`
/// (30 to 120 seconds) sampled from the level, not the entity.
pub fn dont_hunt_for_a_while(m: &mut Mob, lr: &mut LevelRandom) {
    let ticks = lr.next_int_between_inclusive(600, 2400).unwrap_or(600);
    m.extra.piglin.hunt_wait = Some(i64::from(ticks));
}
/// `HoglinAi.setAvoidTarget`: forget the attack target and the walk, and
/// avoid `who`, standing at `at`, for a while.
pub fn set_avoid_target(m: &mut Mob, w: &MobWorld, lr: &mut LevelRandom, who: Who, at: Vec3) {
    if let crate::mobs::TargetChange::Set(target) = w.change_target(m, true, None) {
        m.ai.target = target;
    }
    m.nav_stop();
    let ticks = retreat_duration(lr);
    remember_avoid(m, who, at, ticks);
}
/// `PiglinAi.setAvoidTargetAndDontHuntForAWhile`: forget the anger, the
/// attack target and the walk, avoid `who` for a while and start the
/// `HUNTED_RECENTLY` wait (`dontKillAnyMoreHoglinsForAWhile`).
pub fn set_avoid_target_and_dont_hunt(
    m: &mut Mob,
    w: &MobWorld,
    lr: &mut LevelRandom,
    who: Who,
    at: Vec3,
) {
    m.extra.anger = 0;
    m.extra.piglin.angry_at = None;
    set_avoid_target(m, w, lr, who, at);
    dont_hunt_for_a_while(m, lr);
}
/// `HoglinAi.retreatFromNearestTarget` and `PiglinAi.retreatFromNearestTarget`:
/// retreat from the nearest of the new target, the avoid target and the
/// attack target (`BehaviorUtils.getNearestTarget`: the first one only when
/// it is strictly closer).
pub fn retreat_from_nearest(m: &mut Mob, w: &MobWorld, lr: &mut LevelRandom, who: Who, at: Vec3) {
    let mut nearest = (who, at);
    let avoid = m.extra.piglin.avoid.map(|a| (a.who, a.at));
    let attack =
        m.ai.target
            .and_then(|t| w.target_info(t).map(|i| (t, i.position)));
    for other in [avoid, attack].into_iter().flatten() {
        if m.distance_sqr(other.1) < m.distance_sqr(nearest.1) {
            nearest = other;
        }
    }
    if m.species() == Species::Hoglin {
        set_avoid_target(m, w, lr, nearest.0, nearest.1);
    } else {
        set_avoid_target_and_dont_hunt(m, w, lr, nearest.0, nearest.1);
    }
}
/// `HoglinAi.broadcastRetreat` and `PiglinAi.broadcastRetreat`: every adult
/// hoglin (for a piglin, every adult piglin but the brutes) this one sees
/// retreats from `who` too, once its tick starts.
pub fn broadcast_retreat(m: &Mob, w: &MobWorld, who: Who, at: Vec3, events: &mut Vec<MobEvent>) {
    for &id in &m.extra.piglin.adults {
        if m.species() == Species::Piglin
            && !w.seen(id).is_some_and(|s| s.species == Species::Piglin)
        {
            continue;
        }
        events.push(MobEvent::Retreat {
            mob: id,
            from: who,
            at: [at.x, at.y, at.z],
        });
    }
}
/// What `broadcastRetreat` asks of a mob: it handles the retreat when its
/// next tick starts.
pub fn receive_retreat(m: &mut Mob, from: Who, at: [f64; 3]) {
    m.extra
        .piglin
        .retreats
        .push((from, Vec3::new(at[0], at[1], at[2])));
}
/// `BehaviorUtils.isOtherTargetMuchFurtherAwayThanCurrentAttackTarget` with
/// 4 blocks: `other` is more than 4 blocks further away than the attack
/// target.
pub(super) fn much_further_than_target(m: &Mob, w: &MobWorld, other: Vec3) -> bool {
    let Some(current) =
        m.ai.target
            .and_then(|t| w.target_info(t).map(|i| i.position))
    else {
        return false;
    };
    m.distance_sqr(other) > m.distance_sqr(current) + 16.0
}
/// `Sensor.isEntityAttackable`, or `isEntityAttackableIgnoringLineOfSight`
/// without `check_sight`: `TargetingConditions.forCombat()` within the
/// follow range, scaled by the target's visibility except for the body's
/// current attack target, which ignores invisibility testing.
pub(super) fn attackable(m: &mut Mob, w: &MobWorld, who: Who, check_sight: bool) -> bool {
    let range = m.attrs.follow_range;
    let current = m.ai.target == Some(who);
    match who {
        Who::Player if current => m.can_target_player_ignoring_visibility(w, range, check_sight),
        Who::Player => m.can_target_player(w, range, check_sight),
        Who::Mob(id) => {
            let Some(s) = w.seen(id) else { return false };
            let reach = if current {
                range.max(2.0).powi(2)
            } else {
                w.reach_sqr(id, m, range)
            };
            s.alive
                && !s.playing_dead
                && m.distance_sqr(s.position) <= reach
                && (!check_sight || m.sees(w, who))
        }
    }
}
/// `Sensor.isEntityAttackableIgnoringLineOfSight(recipient, target)` for a
/// broadcast recipient known only by its snapshot: `PiglinAi.setAngerTarget`'s
/// own recheck — forCombat within the recipient's follow range, no sight
/// test, scaled by the target's visibility as seen by the recipient. The
/// recipient's current attack target (`Seen::target`, piglins' stand-in for
/// the `ATTACK_TARGET` memory) ignores invisibility testing. The player
/// rules are `can_target_player`'s (alive, not spectator or creative, never
/// an ally) at the recipient's range.
pub(super) fn recipient_attackable(recipient: &Seen, w: &MobWorld, by: Who) -> bool {
    let range = recipient.follow_range;
    let current = recipient.target == Some(by);
    match by {
        Who::Player => {
            let Some(p) = w.selected_player() else {
                return false;
            };
            let reach = if current {
                range.max(2.0).powi(2)
            } else {
                let visibility =
                    w.player_visibility(p, recipient.id, p.visibility_percent(&recipient.kind.id));
                (range * visibility).max(2.0).powi(2)
            };
            p.alive
                && !p.spectator
                && !p.creative
                && !p.hidden
                && !p.allies.contains(&recipient.id)
                && recipient.position.distance_squared(p.position) <= reach
        }
        Who::Mob(id) => {
            let Some(t) = w.seen(id) else { return false };
            let reach = if current {
                range.max(2.0).powi(2)
            } else {
                w.seen_reach_sqr(id, recipient.id, &recipient.kind.id, range)
            };
            t.alive && !t.playing_dead && recipient.position.distance_squared(t.position) <= reach
        }
    }
}
/// `HoglinAi.maybeRetaliate`: the tests for an adult. It does not take on a
/// piglin while it retreats, nor a hoglin, nor an attacker more than 4
/// blocks further away than its target, nor one it cannot attack.
pub(super) fn hoglin_retaliates(m: &mut Mob, w: &MobWorld, by: Who, at: Vec3) -> bool {
    let species = species_of(w, by);
    if m.extra.piglin.activity == Activity::Avoid && species == Some(Species::Piglin) {
        return false;
    }
    species != Some(Species::Hoglin)
        && !much_further_than_target(m, w, at)
        && attackable(m, w, by, true)
}
/// Erases a hoglin's `BREED_TARGET` memory (`HoglinAi.wasHurtBy` and
/// `HoglinAi.setAttackTarget` both do): the breed goal the walk rides on
/// then stops at its next check. The love timer is not this memory: vanilla
/// leaves the hoglin in love (hearts keep running, and the walk can start
/// again once it is idle), so clearing `in_love` here would overreach.
pub fn forget_breed_target(m: &mut Mob) {
    m.extra.piglin.breed_target = None;
}
/// `HoglinAi.wasHurtBy`, which `Hoglin.hurtServer` calls: erases `PACIFIED`
/// and `BREED_TARGET` (the love timer itself is untouched, so the hoglin
/// stays in love and the walk can start again): a hit ends the pacified
/// state and stops the breed walk to its partner; a baby retreats from the
/// attacker, an adult retaliates when `maybeRetaliate` allows. The hurt-by
/// goal does the retaliating, so a hit that does not get it is used up. A
/// retaliation is broadcast to the visible adult hoglins
/// (`broadcastAttackTarget`, `NEAREST_VISIBLE_ADULT_HOGLINS`).
pub(super) fn hoglin_hurt(
    m: &mut Mob,
    w: &MobWorld,
    lr: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
    by: Who,
) {
    m.extra.ints[0] = 0;
    forget_breed_target(m);
    let Some(at) = w.target_info(by).map(|t| t.position) else {
        return;
    };
    if m.is_baby() {
        retreat_from_nearest(m, w, lr, by, at);
        m.ai.last_hurt_by = None;
    } else if !hoglin_retaliates(m, w, by, at) {
        m.ai.last_hurt_by = None;
    } else {
        for &mob in &m.extra.piglin.adults {
            events.push(w.route_player_event(MobEvent::HoglinAttackTarget {
                mob,
                target: by,
                player: None,
            }));
        }
    }
}
/// `HoglinAi.setAttackTargetIfCloserThanCurrent` for a hoglin that received a
/// broadcast: nothing while pacified; otherwise `BehaviorUtils.getNearestTarget`
/// and `setAttackTarget` on it — the new target unless the current one is
/// strictly nearer (`getTargetNearestMe`), and that call erases
/// `BREED_TARGET` either way. `position` gives the current (true) or incoming
/// (false) target's place; a current target it cannot place counts as absent.
/// Player positions must resolve the corresponding concrete identity. Returns
/// the nearest target for the event dispatcher to approve before committing
/// it, without changing the receiving mob; a returned current target means
/// only the breed-target erasure of that call still applies.
pub fn receive_attack_target(
    m: &Mob,
    target: Who,
    position: impl Fn(Who, bool) -> Option<Vec3>,
) -> Option<Who> {
    if m.extra.ints[0] > 0 {
        return None;
    }
    let Some(current) = m.ai.target else {
        return Some(target);
    };
    let Some(now) = position(current, true) else {
        return Some(target);
    };
    let new = position(target, false)?;
    Some(if m.distance_sqr(now) < m.distance_sqr(new) {
        current
    } else {
        target
    })
}
/// `PiglinAi.wasHurtBy`'s `stopHoldingOffHandItem` without bartering: the
/// admiring ends, and the game, handling the `FinishAdmiring` raised here,
/// takes the off-hand item (currency is lost, anything else put away).
pub fn stop_admiring(m: &mut Mob) {
    if m.extra.off_hand_id().is_none() {
        return;
    }
    m.extra.using_item = 0;
    m.extra.piglin.hit_stop = true;
    m.outbox.push(MobEvent::FinishAdmiring { mob: m.id });
}
/// Whether two entities are of one type: both the player, or both mobs of
/// one species.
pub(super) fn same_type(w: &MobWorld, a: Who, b: Who) -> bool {
    match (a, b) {
        (Who::Player, Who::Player) => true,
        (Who::Mob(_), Who::Mob(_)) => {
            species_of(w, a).is_some() && species_of(w, a) == species_of(w, b)
        }
        _ => false,
    }
}
/// `PiglinAi.broadcastAngerTarget`: as a hit on a baby, or on an adult that
/// retaliates, calls it, every adult piglin and brute of its stored
/// `NEARBY_ADULT_PIGLINS` is offered the attacker, hoglin gates aside.
/// Membership is the sensor list as last sensed, not a live scan; who is
/// called is read from that list, nearest first. Each recipient is then
/// tested as vanilla tests it, in vanilla's order: a hoglin attacker is
/// skipped for a recipient that cannot hunt it (`Piglin.canHunt` is the
/// saved `CannotHunt` flag inverted, a brute's is always false) or for a
/// hoglin that cannot be hunted (`Hoglin.canBeHunted`); the attacker is
/// taken only when it is not further than the recipient's current anger
/// target (`setAngerTargetIfCloserThanCurrent` over `ANGRY_AT`, ties to
/// the attacker); and `PiglinAi.setAngerTarget` rechecks that the target
/// is attackable ignoring line of sight from the recipient. The game
/// applies the accepted target as that `setAngerTarget`: `ANGRY_AT` for
/// 600 ticks, the hunt wait for a hoglin, and `UNIVERSAL_ANGER` for a
/// player under the rule. The closer-than-current test is rechecked at
/// delivery against the recipient's live anger (a second broadcast in
/// the same tick still sees the snapshot anger), with a player current
/// resolved through the recipient's bound player.
pub(super) fn broadcast_anger(m: &Mob, w: &MobWorld, by: Who, events: &mut Vec<MobEvent>) {
    let hoglin = species_of(w, by) == Some(Species::Hoglin);
    let huntable = matches!(by, Who::Mob(id) if w.seen(id).is_some_and(|s| s.huntable));
    let Some(by_pos) = w
        .target_info(by)
        .and_then(|t| t.alive.then_some(t.position))
    else {
        return;
    };
    for &mob in &m.extra.piglin.nearby_adults {
        let Some(s) = w.seen(mob) else { continue };
        if !s.alive || !(s.species == Species::Piglin || s.species == Species::PiglinBrute) {
            continue;
        }
        let can_hunt = s.species == Species::Piglin && !s.cannot_hunt;
        if hoglin && (!can_hunt || !huntable) {
            continue;
        }
        // `setAngerTargetIfCloserThanCurrent`: the current `ANGRY_AT`
        // entity, resolved as `getLivingEntityFromUUIDMemory` resolves it
        // (only an unresolved one — gone from the level, `removed` here —
        // counts as no current target; a dead body still in the level
        // resolves and stands), stands unless the attacker is at least as
        // near (`BehaviorUtils.getTargetNearestMe`: the first only when
        // strictly nearer). A player current is not resolved here:
        // `Who::Player` in this snapshot is the player the broadcaster
        // sees, not necessarily the recipient's anger at, so the offer is
        // sent on and delivery rechecks it against the recipient's own
        // bound player.
        if let Some(current) = s.angry_at {
            match current {
                Who::Mob(id) => {
                    if by == Who::Mob(id) {
                        continue;
                    }
                    if let Some(cur) = w.seen(id).filter(|t| !t.removed)
                        && s.position.distance_squared(cur.position)
                            < s.position.distance_squared(by_pos)
                    {
                        continue;
                    }
                }
                Who::Player => {}
            }
        }
        if !recipient_attackable(s, w, by) {
            continue;
        }
        events.push(w.route_player_event(MobEvent::PiglinAngerTarget {
            mob,
            target: by,
            player: None,
        }));
    }
}
/// `PiglinAi.maybeRetaliate` with a player's hit under the `universal_anger`
/// rule: `setAngerTargetToNearestTargetablePlayerIfFound` for the hit piglin
/// (its nearest visible attackable player, else the attacker), then
/// `broadcastUniversalAnger`: every adult piglin and brute around it
/// (`NEARBY_ADULT_PIGLINS`), with a target or not, takes its own nearest
/// visible attackable player. Which player is nearest to each needs every
/// player, so the game answers the event; `player` is the attacker's
/// connection, which the mob's tick fills in.
pub(super) fn broadcast_universal_anger(m: &Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let piglins = m
        .extra
        .piglin
        .nearby_adults
        .iter()
        .copied()
        .filter(|&id| w.seen(id).is_some_and(|s| s.alive))
        .collect();
    events.push(
        w.route_initial_player_event(MobEvent::PiglinUniversalAnger {
            mob: m.id,
            piglins,
            player: None,
        }),
    );
}
/// `PiglinAi.maybeRetaliate`: the tests. Not while retreating, only against
/// an attacker it can attack and that is not more than 4 blocks further away
/// than its target.
pub(super) fn piglin_retaliates(m: &mut Mob, w: &MobWorld, by: Who, at: Vec3) -> bool {
    m.extra.piglin.activity != Activity::Avoid
        && attackable(m, w, by, false)
        && !much_further_than_target(m, w, at)
}
/// `PiglinAi.wasHurtBy`, which `Piglin.hurtServer` calls: another piglin's
/// hit changes nothing. Any other ends the admiring, the celebration and the
/// dance, and an avoid target of another kind. A baby flees the attacker for 5 seconds
/// and calls the adults around it; an adult retreats from a hoglin when
/// hoglins outnumber piglins and otherwise retaliates when `maybeRetaliate`
/// allows. The hurt-by goal does the retaliating, so a hit that does not get
/// it is used up.
pub(super) fn piglin_hurt(
    m: &mut Mob,
    w: &MobWorld,
    lr: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
    by: Who,
) {
    let species = species_of(w, by);
    // `PiglinBruteAi.wasHurtBy` too: an `AbstractPiglin`'s hit is no one's to answer.
    if species == Some(Species::Piglin)
        || (m.species() == Species::PiglinBrute && species == Some(Species::PiglinBrute))
    {
        return;
    }
    stop_admiring(m);
    // `brain.eraseMemory(ADMIRING_ITEM)`, and a player's blow disables
    // admiring for 400 ticks.
    m.extra.piglin.seen_admire = 0;
    if by == Who::Player {
        m.extra.piglin.admire_disabled = 400;
    }
    m.extra.scratch[0] = 0;
    m.extra.scratch[1] = 0;
    // `PiglinAi.wasHurtBy` erases CELEBRATE_LOCATION, which `extra.home` is
    // for a piglin; `PiglinBruteAi.wasHurtBy` erases nothing, and the brute's
    // home there is the memory it walks back to.
    if m.species() == Species::Piglin {
        m.extra.home = None;
    }
    if let Some(avoided) = avoid_target(m)
        && !same_type(w, avoided, by)
    {
        m.extra.piglin.avoid = None;
    }
    let Some(at) = w.target_info(by).map(|t| t.position) else {
        return;
    };
    if m.is_baby() {
        remember_avoid(m, by, at, 100);
        if attackable(m, w, by, false) {
            broadcast_anger(m, w, by, events);
        }
        m.ai.last_hurt_by = None;
    // `PiglinBruteAi.wasHurtBy` is `maybeRetaliate` alone: a brute never
    // retreats from hoglins, so the outnumbered retreat is a piglin's.
    } else if species == Some(Species::Hoglin)
        && m.species() == Species::Piglin
        && hoglins_outnumber_piglins(m)
    {
        set_avoid_target_and_dont_hunt(m, w, lr, by, at);
        broadcast_retreat(m, w, by, at, events);
        m.ai.last_hurt_by = None;
    } else if piglin_retaliates(m, w, by, at) {
        if by == Who::Player && w.universal_anger {
            broadcast_universal_anger(m, w, events);
        } else {
            // `maybeRetaliate`: its own anger at the attacker, then the
            // adults around it called to the same (`broadcastAngerTarget`
            // sets theirs when the game applies it).
            set_anger_target(m, by, (species == Some(Species::Hoglin)).then_some(lr));
            // `maybeRetaliate`: `broadcastAngerTarget` calls the adult piglins around it
            // to the attacker, a brute's as a piglin's: the piglins and the brutes.
            broadcast_anger(m, w, by, events);
        }
    } else {
        m.ai.last_hurt_by = None;
    }
}
/// What a piglin, a brute or a hoglin handles before its goals run: the
/// retreats other mobs broadcast to it, the hit `wasHurtBy` reacts to and,
/// for a piglin, its celebration. `PiglinBruteAi.wasHurtBy` is
/// `PiglinAi.maybeRetaliate` too, so a brute's hit broadcasts its anger
/// from the tick that stores `NEARBY_ADULT_PIGLINS`.
pub fn before_goals(m: &mut Mob, w: &MobWorld, lr: &mut LevelRandom, events: &mut Vec<MobEvent>) {
    for (from, at) in std::mem::take(&mut m.extra.piglin.retreats) {
        retreat_from_nearest(m, w, lr, from, at);
    }
    if let Some(by) = m.ai.last_hurt_by
        && m.ai.last_hurt_by_time != m.extra.piglin.hurt_seen
    {
        m.extra.piglin.hurt_seen = m.ai.last_hurt_by_time;
        if m.species() == Species::Hoglin {
            hoglin_hurt(m, w, lr, events, by);
        } else {
            piglin_hurt(m, w, lr, events, by);
        }
    }
    if m.species() == Species::Piglin {
        celebrate(m, w);
    }
}
