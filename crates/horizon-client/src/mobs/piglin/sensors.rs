use super::*;

/// `Sensor.isEntityTargetable`: `TargetingConditions.forNonCombat()` within
/// the follow range and in sight, which a `NearestVisibleLivingEntities`
/// applies to every entity it lists. The range is scaled by the target's
/// visibility, except for the body's current attack target (`ai.target`,
/// the stand-in for the `ATTACK_TARGET` memory), which is tested with
/// invisibility testing ignored. `Sensor.updateTargetingConditionRanges`
/// is inlined: every sight test reads the current follow range.
pub(super) fn visible(m: &mut Mob, w: &MobWorld, who: Who) -> bool {
    let range = m.attrs.follow_range;
    let current = m.ai.target == Some(who);
    match who {
        Who::Player => {
            let Some(p) = w.selected_player() else {
                return false;
            };
            if !p.alive || p.spectator || p.hidden {
                return false;
            }
            let visibility = if current {
                1.0
            } else {
                w.player_visibility(p, m.id, p.visibility_percent(&m.kind.id))
            };
            let r = (range * visibility).max(2.0);
            m.distance_sqr(p.position) <= r * r && m.sees(w, who)
        }
        Who::Mob(id) => {
            let Some(s) = w.seen(id) else { return false };
            let reach = if current {
                range.max(2.0).powi(2)
            } else {
                w.reach_sqr(id, m, range)
            };
            s.alive && m.distance_sqr(s.position) <= reach && m.sees(w, who)
        }
    }
}
/// `PiglinAi.isPlayerHoldingLovedItem`: gold or anything else in
/// `#piglin_loved`, in either hand.
pub(super) fn holds_loved(w: &MobWorld, p: &crate::mobs::PlayerView) -> bool {
    let Some(tag) = w
        .items
        .and_then(|i| i.item_tags.get("minecraft:piglin_loved"))
    else {
        return false;
    };
    [&p.main_hand, &p.off_hand]
        .into_iter()
        .flatten()
        .any(|item| tag.contains(&**item))
}
/// `HoglinSpecificSensor.doTick`: the adult piglins and hoglins in sight,
/// counted, with the nearest piglin and the hoglins themselves. (The sensor
/// also looks up the nearest repellent; `tick_sensors` does that.)
pub(super) fn hoglin_sense(m: &mut Mob, w: &MobWorld) {
    let mut piglins = 0;
    let mut nearest = None;
    let mut hoglins = Vec::new();
    for who in living_near(m, w) {
        let Who::Mob(id) = who else { continue };
        let Some(s) = w.seen(id) else { continue };
        if s.baby || !matches!(s.species, Species::Piglin | Species::Hoglin) || !visible(m, w, who)
        {
            continue;
        }
        if s.species == Species::Piglin {
            piglins += 1;
            nearest = nearest.or(Some(id));
        } else {
            hoglins.push(id);
        }
    }
    let b = &mut m.extra.piglin;
    b.piglins = piglins;
    b.hoglins = hoglins.len() as i32;
    b.nearest_piglin = nearest;
    b.adults = hoglins;
}
/// `PiglinSpecificSensor.doTick`: what a piglin sees: adult piglins (brutes
/// too) and hoglins counted, the nearest baby hoglin, the nearest zombified
/// piglin or zoglin, the nearest wither skeleton or wither, a player holding
/// gold, and `NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD`. It also stores
/// `NEARBY_ADULT_PIGLINS` from the `NEAREST_LIVING_ENTITIES` list, which
/// needs no sight test (see [`sense_nearby_adults`]).
pub(super) fn piglin_sense(m: &mut Mob, w: &MobWorld) {
    let mut adults = Vec::new();
    let mut nearby_adults = Vec::new();
    let mut hoglins = 0;
    let mut baby_hoglin = None;
    let mut zombified = None;
    let mut nemesis = None;
    let mut loved = false;
    let mut gold_less_player = None;
    for who in living_near(m, w) {
        match who {
            Who::Player => {
                // `PiglinSpecificSensor.doTick` loops every visible living
                // entity, players included, nearest first: any of them
                // holding a loved item counts, and the gold-less memory is
                // the first visible player wearing no safe armour that the
                // piglin may attack — not necessarily the tick's player.
                // Each candidate is tested as the tick's player, so
                // `visible` and `can_target_player` read them.
                let mut candidates: Vec<(PlayerKey, [i32; 4], f64)> = w
                    .level_players()
                    .map(|(key, p)| (key, p.uuid, m.distance_sqr(p.position)))
                    .collect();
                candidates.sort_by(|a, b| a.2.total_cmp(&b.2));
                for (key, uuid, _) in candidates {
                    let (holds, gold_less) = w.as_player(m, key, |m, w| {
                        if !visible(m, w, Who::Player) {
                            return (false, false);
                        }
                        let Some(p) = w.selected_player() else {
                            return (false, false);
                        };
                        (
                            !p.spectator && holds_loved(w, p),
                            !p.gold_armor && m.can_target_player(w, m.attrs.follow_range, false),
                        )
                    });
                    loved |= holds;
                    if gold_less_player.is_none() && gold_less {
                        gold_less_player = Some(uuid);
                    }
                    if loved && gold_less_player.is_some() {
                        break;
                    }
                }
            }
            Who::Mob(id) => {
                let Some(s) = w.seen(id) else { continue };
                let (species, baby) = (s.species, s.baby);
                if !baby && matches!(species, Species::Piglin | Species::PiglinBrute) {
                    nearby_adults.push(id);
                }
                match species {
                    Species::Hoglin if baby && baby_hoglin.is_none() && visible(m, w, who) => {
                        baby_hoglin = Some(id);
                    }
                    Species::Hoglin if !baby && visible(m, w, who) => {
                        hoglins += 1;
                    }
                    Species::Piglin | Species::PiglinBrute if !baby && visible(m, w, who) => {
                        adults.push(id);
                    }
                    Species::WitherSkeleton | Species::Wither
                        if nemesis.is_none() && visible(m, w, who) =>
                    {
                        nemesis = Some(who);
                    }
                    Species::ZombifiedPiglin | Species::Zoglin
                        if zombified.is_none() && visible(m, w, who) =>
                    {
                        zombified = Some(who);
                    }
                    _ => {}
                }
            }
        }
    }
    let b = &mut m.extra.piglin;
    b.piglins = adults.len() as i32;
    b.adults = adults;
    b.nearby_adults = nearby_adults;
    b.hoglins = hoglins;
    b.baby_hoglin = baby_hoglin;
    b.zombified = zombified;
    b.nemesis = nemesis;
    b.gold_less_player = gold_less_player;
    b.sees_loved = loved;
}
/// `PiglinAi.findNearbyAdultPiglins` at sense time, for a brute: the
/// `NEAREST_LIVING_ENTITIES` list's adult piglins and brutes, nearest
/// first, no sight test. `piglin_sense` collects the same list in its
/// loop; a brute's `PiglinBruteSpecificSensor` run stores only this.
pub(super) fn sense_nearby_adults(m: &mut Mob, w: &MobWorld) {
    let mut nearby_adults = Vec::new();
    for who in living_near(m, w) {
        let Who::Mob(id) = who else { continue };
        if w.seen(id)
            .is_some_and(|s| !s.baby && matches!(s.species, Species::Piglin | Species::PiglinBrute))
        {
            nearby_adults.push(id);
        }
    }
    m.extra.piglin.nearby_adults = nearby_adults;
}
/// `Brain.setActiveActivityToFirstValid`: the first valid activity of a
/// piglin's list (admiring, fighting, avoiding, celebrating, riding, idle), of
/// a brute's (fighting, idle) or of a hoglin's (fighting, avoiding, idle). An
/// activity is valid while the memory it requires is there.
pub fn activity(m: &Mob) -> Activity {
    let b = &m.extra.piglin;
    let piglin = m.species() == Species::Piglin;
    // `ADMIRING_ITEM`: a gold item in the off hand being admired (a charging
    // crossbow counts `using_item` up too), or one `StartAdmiringItemIfSeen`
    // saw lying around.
    if piglin && ((m.extra.off_hand_id().is_some() && m.extra.using_item > 0) || b.seen_admire > 0)
    {
        Activity::Admire
    } else if m.ai.target.is_some() {
        Activity::Fight
    } else if b.avoid.is_some() {
        Activity::Avoid
    } else if piglin && m.extra.scratch[1] > 0 && m.extra.home.is_some() {
        Activity::Celebrate
    } else if piglin && b.ride.is_some() {
        Activity::Ride
    } else {
        Activity::Idle
    }
}
/// `Brain.Provider.makeBrain`: `Sensor.randomlyDelayStart` draws from the
/// entity in provider order, both at construction and when loading a Brain.
pub(crate) fn delay_sensors(m: &mut Mob) {
    // Nearest living, players, then items (nearest adult for hoglins).
    for _ in 0..3 {
        let _ = m.random.next_int_bound(20);
    }
    if m.species() != Species::Hoglin {
        m.extra.piglin.hurt_in = m.random.next_int_bound(20).unwrap_or(0);
    }
    m.extra.piglin.sense_in = m.random.next_int_bound(20).unwrap_or(0);
}

/// Whether a piglin is actively admiring gold, walking to a sighted gold item, or holding a gold
/// ingot in its off hand for bartering.
pub(in crate::mobs) fn dab_bartering(m: &Mob) -> bool {
    m.extra.using_item > 0
        || m.extra.piglin.seen_admire > 0
        || m.extra.off_hand_id() == Some("minecraft:gold_ingot")
}

/// Count brain turns, not entity age. Even an initial delay of zero fires
/// just once on the first turn.
pub(super) fn sensor_due(delay: &mut i32, delta: i32) -> bool {
    *delay -= delta;
    if *delay > 0 {
        return false;
    }
    *delay = 20;
    true
}

pub(super) fn tick_anger(m: &mut Mob) -> bool {
    if m.extra.anger > 0 {
        m.extra.anger -= 1;
        if m.extra.anger == 0 {
            m.extra.piglin.angry_at = None;
            return true;
        }
    }
    false
}

/// `Brain.forgetOutdatedMemories`: expire memories before sensors and
/// behaviours. An expired anger can invalidate the held player target.
pub(super) fn forget_memories(m: &mut Mob) -> bool {
    let delta = crate::mobs::dab::ai_step_ticks(m);
    if m.species() == Species::Piglin {
        m.extra.piglin.hunt_wait = match m.extra.piglin.hunt_wait {
            Some(i64::MAX) => Some(i64::MAX),
            Some(ttl) if ttl >= i64::from(delta) => Some(ttl - i64::from(delta)),
            _ => None,
        };
    } else if m.extra.ints[0] > 0 {
        m.extra.ints[0] = (m.extra.ints[0] - delta).max(0); // Hoglin PACIFIED.
    }
    let expired = match m.extra.piglin.avoid.as_mut() {
        Some(a) => {
            a.ttl.tick();
            !a.ttl.present()
        }
        None => false,
    };
    if expired {
        m.extra.piglin.avoid = None;
    }
    // `RIDE_TARGET` expires the same way.
    let ride_expired = match m.extra.piglin.ride.as_mut() {
        Some(r) => {
            r.ttl.tick();
            !r.ttl.present()
        }
        None => false,
    };
    if ride_expired {
        m.extra.piglin.ride = None;
    }
    if m.species() != Species::Piglin {
        return false;
    }
    let anger_ended = tick_anger(m);
    let b = &mut m.extra.piglin;
    b.admire_disabled = (b.admire_disabled - delta).max(0);
    b.walk_off = (b.walk_off - delta).max(0);
    b.seen_admire = (b.seen_admire - delta).max(0);
    b.ate_recently = (b.ate_recently - delta).max(0);
    let universal_ended = b.universal_anger > 0 && b.universal_anger <= delta;
    b.universal_anger = (b.universal_anger - delta).max(0);
    anger_ended || universal_ended
}

/// `Brain.tickSensors`: `Sensor.tick` runs each due scan in provider order.
pub(super) fn tick_sensors(m: &mut Mob, w: &MobWorld) {
    let delta = crate::mobs::dab::ai_step_ticks(m);
    if m.species() == Species::Piglin && sensor_due(&mut m.extra.piglin.hurt_in, delta) {
        // `HurtBySensor.doTick`: damage is forgotten after 40 ticks.
        m.extra.piglin.hurt = m
            .last_damage
            .as_ref()
            .is_some_and(|(_, at)| i64::from(m.age) - at <= 40);
    }
    if sensor_due(&mut m.extra.piglin.sense_in, delta) {
        match m.species() {
            Species::Piglin => {
                m.extra.repellent = find_piglin_repellent(m, w);
                piglin_sense(m, w);
            }
            Species::Hoglin => {
                m.extra.repellent = find_hoglin_repellent(m, w);
                hoglin_sense(m, w);
            }
            _ => sense_nearby_adults(m, w),
        }
    }
}

/// `Piglin.customServerAiStep` and `Hoglin.customServerAiStep`: `Brain.tick`
/// after the selectors, then update the activity and finally check conversion.
pub fn brain_step(m: &mut Mob, cx: &mut Cx) {
    let anger_ended = forget_memories(m);
    tick_sensors(m, cx.w);
    if let Some(a) = m.extra.piglin.avoid.as_mut()
        && let Some(p) = cx.w.target_info(a.who)
    {
        a.at = p.position;
    }
    if m.species() == Species::Piglin {
        m.extra.piglin.brain_tick = m.age;
        copy_to_avoid(m, cx);
        // `StopHoldingItemIfNoLongerAdmiring`: the admired item is in
        // the off hand; a spear in use counts up instead.
        if m.extra.using_item > 0 && m.extra.off_hand_id().is_some() {
            m.extra.using_item -= 1;
            if m.extra.using_item == 0 {
                cx.events.push(MobEvent::FinishAdmiring { mob: m.id });
            }
        }
        check_target(m, cx.w, anger_ended);
        // The idle activity's behaviours: `babySometimesRideBabyHoglin`.
        if m.extra.piglin.activity == Activity::Idle {
            baby_sometimes_ride_baby_hoglin(m, cx);
        }
    } else {
        hoglin_repellent(m, cx.w);
    }
    if m.extra.piglin.activity == Activity::Avoid && wants_to_stop_fleeing(m, cx.w) {
        m.extra.piglin.avoid = None;
    }
    // The ride activity's behaviours.
    if m.species() == Species::Piglin && m.extra.piglin.activity == Activity::Ride {
        mount(m, cx);
        dismount_or_skip_mounting(m, cx.w);
    }
    update_activity(m, cx.w, cx.events);
    tick_conversion(m, cx.w, cx.events);
}
/// `Zoglin.customServerAiStep` after the brain: `Zoglin.updateActivity` plays
/// the angry grunt when the fight activity starts.
pub fn zoglin_step(m: &mut Mob, cx: &mut Cx) {
    let now = if m.ai.target.is_some() {
        Activity::Fight
    } else {
        Activity::Idle
    };
    let before = std::mem::replace(&mut m.extra.piglin.activity, now);
    if now == Activity::Fight && before != Activity::Fight {
        m.voice("entity.zoglin.angry", cx.events);
    }
}
/// `HoglinAi.updateActivity`, `PiglinAi.updateActivity` and
/// `PiglinBruteAi.updateActivity`: take the first valid activity and, when it
/// is not the one it was in, make the sound that goes with the new one; a
/// piglin then gets off a baby it rides once it has no ride target
/// (`isBabyRidingBaby`).
pub(super) fn update_activity(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let now = activity(m);
    let before = std::mem::replace(&mut m.extra.piglin.activity, now);
    if before != now {
        match m.species() {
            Species::PiglinBrute => play_brute_sound(m, events),
            Species::Hoglin => m.voice(hoglin_sound(m, w, now), events),
            _ => m.voice(piglin_sound(m, w, now), events),
        }
    }
    // `PiglinAi.updateActivity` (the brute's and the hoglin's do the same):
    // `body.setAggressive(brain.hasMemoryValue(ATTACK_TARGET))`, every tick,
    // whatever activity stands — an admiring piglin holding a target is
    // aggressive though no fight goal runs.
    m.ai.aggressive = m.ai.target.is_some();
    // A baby that rides a baby but has no ride target (any more) gets off.
    if m.species() == Species::Piglin && m.extra.piglin.ride.is_none() && is_baby_riding_baby(m, w)
    {
        dismount(m, w);
    }
}
/// `PiglinAi.isBabyRidingBaby`: a baby piglin on a baby piglin or a baby
/// hoglin.
pub(super) fn is_baby_riding_baby(m: &Mob, w: &MobWorld) -> bool {
    if !m.is_baby() {
        return false;
    }
    m.extra
        .mount
        .and_then(|id| w.seen(id))
        .is_some_and(|v| v.baby && matches!(v.species, Species::Piglin | Species::Hoglin))
}
/// `Hoglin.isConverting` and `AbstractPiglin.isConverting`: in a dimension
/// that is not piglin safe, a mob that is not immune and has AI.
pub(super) fn converting(m: &Mob, w: &MobWorld) -> bool {
    w.dimension_type.piglins_zombify && !m.extra.flag2 && !m.no_ai
}
/// `Hoglin.getAmbientSound`: the sound of the activity it is in
/// (`HoglinAi.getSoundForCurrentActivity`).
pub fn hoglin_ambient(m: &Mob, w: &MobWorld) -> &'static str {
    hoglin_sound(m, w, m.extra.piglin.activity)
}
/// `Piglin.getAmbientSound`: the sound of the activity it is in
/// (`PiglinAi.getSoundForCurrentActivity`).
pub fn piglin_ambient(m: &Mob, w: &MobWorld) -> &'static str {
    piglin_sound(m, w, m.extra.piglin.activity)
}
/// `HoglinAi.getSoundForActivity`: a retreat grunt while retreating,
/// converting or near a repellent, an angry one while fighting.
pub(super) fn hoglin_sound(m: &Mob, w: &MobWorld, activity: Activity) -> &'static str {
    if activity == Activity::Avoid || converting(m, w) {
        "entity.hoglin.retreat"
    } else if activity == Activity::Fight {
        "entity.hoglin.angry"
    } else if m.extra.repellent.is_some() {
        "entity.hoglin.retreat"
    } else {
        "entity.hoglin.ambient"
    }
}
/// `PiglinAi.getSoundForActivity`: angry while fighting, a retreat grunt
/// while converting, retreating from something within 12 blocks or near a
/// repellent, then admiring, celebrating, jealous of a player holding gold,
/// or the plain grunt.
pub(super) fn piglin_sound(m: &Mob, w: &MobWorld, activity: Activity) -> &'static str {
    let b = &m.extra.piglin;
    if activity == Activity::Fight {
        "entity.piglin.angry"
    } else if converting(m, w)
        || (activity == Activity::Avoid && b.avoid.is_some_and(|a| m.distance_sqr(a.at) < 144.0))
    {
        "entity.piglin.retreat"
    } else if activity == Activity::Admire {
        "entity.piglin.admiring_item"
    } else if activity == Activity::Celebrate {
        "entity.piglin.celebrate"
    } else if b.sees_loved {
        "entity.piglin.jealous"
    } else if m.extra.repellent.is_some() {
        "entity.piglin.retreat"
    } else {
        "entity.piglin.ambient"
    }
}
/// `PiglinBruteAi.playActivitySound`: a brute's `PiglinBrute.playAngrySound`
/// while the fight activity is the active one; its other activity (idle) says
/// nothing.
pub(super) fn play_brute_sound(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if m.extra.piglin.activity == Activity::Fight {
        m.voice("entity.piglin_brute.angry", events);
    }
}
/// `PiglinBruteAi.maybePlayActivitySound`: the level random is drawn on every
/// tick, fighting or not; a hit only growls in a fight.
pub(super) fn maybe_play_brute_sound(
    m: &mut Mob,
    lr: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
) {
    if lr.next_float() < 0.0125 {
        play_brute_sound(m, events);
    }
}
