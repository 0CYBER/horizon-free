//! Threats, bells, raids and shelter decisions.
use super::{
    Act, B, Bx, Mob, MobEvent, MobWorld, RandomSource, Timed, WalkTarget, block_of, brain_mut,
    closer_to_center, dist_sqr, homes_in_range, mem, no_blocks_above, panic_condition,
};
use crate::mobs::villager;

pub(super) fn panic_trigger(m: &mut Mob, cx: &mut Bx, t: &mut Timed) -> bool {
    t.begin(cx.level.random(), cx.now);
    // VillagerPanicTrigger.start
    if panic_condition(m) {
        if !brain_mut(m).is_active(Act::Panic) {
            let mm = mem(m);
            mm.path.clear();
            mm.walk_target.clear();
            mm.look_target.clear();
            mm.breed_target.clear();
            mm.interaction_target.clear();
        }
        brain_mut(m).set_active_if_possible(Act::Panic);
    }
    true
}

pub(super) fn react_to_bell(m: &mut Mob) -> bool {
    if !mem(m).heard_bell_time.present() {
        return false;
    }
    if !villager::raid_nearby(m) {
        brain_mut(m).set_active_if_possible(Act::Hide);
    }
    true
}

pub(super) fn set_raid_status(m: &mut Mob, cx: &mut Bx) -> bool {
    if cx.level.random().next_int_bound(20).unwrap_or(0) != 0 {
        return false;
    }
    match villager::raid_state(m) {
        Some(true) => {
            let b = brain_mut(m);
            b.default_activity = Act::Raid;
            b.set_active_if_possible(Act::Raid);
        }
        Some(false) => {
            let b = brain_mut(m);
            b.default_activity = Act::PreRaid;
            b.set_active_if_possible(Act::PreRaid);
        }
        None => {}
    }
    true
}

pub(super) fn calm_down(m: &mut Mob, w: &MobWorld, running: &mut bool) -> bool {
    let mm = mem(m);
    let scared = mm.hurt_by.present()
        || mm.nearest_hostile.present()
        || mm.hurt_by_entity.value().is_some_and(|e| {
            w.target_info(e)
                .is_some_and(|t| t.position.distance_squared(m.position) <= 36.0)
        });
    if !scared {
        let mm = mem(m);
        mm.hurt_by.clear();
        mm.hurt_by_entity.clear();
        brain_mut(m).update_from_schedule(w.game_time, w.day_time);
    }
    *running = true;
    true
}

pub(super) fn walk_away_from(m: &mut Mob, w: &MobWorld, hostile: bool) -> bool {
    let mm = mem(m);
    let from = if hostile {
        mm.nearest_hostile.value()
    } else {
        mm.hurt_by_entity.value()
    };
    let Some(from) = from else { return false };
    if mm.walk_target.present() {
        return false;
    }
    let Some(avoid) = w.target_info(from).map(|t| t.position) else {
        return false;
    };
    if m.position.distance_squared(avoid) >= 36.0 {
        return false;
    }
    for _ in 0..10 {
        if let Some(p) = m.land_random_pos_away(w, 16, 7, [avoid.x, avoid.y, avoid.z]) {
            mem(m).walk_target.set(WalkTarget::point(p, 0.75, 0));
            break;
        }
    }
    true
}

pub(super) fn ring_bell(m: &mut Mob, cx: &mut Bx) -> bool {
    let Some(bell) = mem(m).meeting_point.value() else {
        return false;
    };
    if cx.level.random().next_float() <= 0.95 {
        return false;
    }
    if dist_sqr(bell, block_of(m.position)) < 9
        && cx.w.block_name(bell[0], bell[1], bell[2]) == "minecraft:bell"
    {
        cx.events.push(MobEvent::RingBell { bell });
    }
    true
}

pub(super) fn reset_raid_status(m: &mut Mob, cx: &mut Bx) -> bool {
    if cx.level.random().next_int_bound(20).unwrap_or(0) != 0 {
        return false;
    }
    if villager::raid_over_or_lost(m) {
        let b = brain_mut(m);
        b.default_activity = Act::Idle;
        b.update_from_schedule(cx.w.game_time, cx.w.day_time);
    }
    true
}

pub(super) fn raid_sequence(
    m: &mut Mob,
    cx: &mut Bx,
    victory: bool,
    then: &mut B,
    running: &mut bool,
) -> bool {
    let state = villager::raid_status(m);
    let ok = if victory {
        state == villager::RAID_VICTORY
    } else {
        state == villager::RAID || state == villager::PRE_RAID
    };
    if !ok {
        return false;
    }
    let fired = then.trigger(m, cx);
    *running = fired;
    fired
}

pub(super) fn celebrate(m: &mut Mob, cx: &mut Bx, t: &mut Timed) -> bool {
    let here = block_of(m.position);
    if villager::raid_status(m) != villager::RAID_VICTORY || !no_blocks_above(m, cx.w, here) {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    true
}

pub(super) fn locate_hiding_place(
    m: &mut Mob,
    w: &MobWorld,
    radius: i32,
    speed: f32,
    close: i32,
) -> bool {
    if mem(m).walk_target.present() {
        return false;
    }
    let near = homes_in_range(m, w, close + 1)
        .into_iter()
        .next()
        .filter(|p| closer_to_center(*p, m.position, f64::from(close)));
    let place = near
        .or_else(|| {
            let mut all = homes_in_range(m, w, radius);
            // Util.toShuffledList with the mob's random.
            for i in (2..=all.len()).rev() {
                let j = m.random.next_int_bound(i as i32).unwrap_or(0) as usize;
                all.swap(i - 1, j);
            }
            all.into_iter().next()
        })
        .or_else(|| mem(m).home.value());
    if let Some(p) = place {
        let far = !closer_to_center(p, m.position, f64::from(close));
        let mm = mem(m);
        mm.path.clear();
        mm.look_target.clear();
        mm.breed_target.clear();
        mm.interaction_target.clear();
        mm.hiding_place.set(p);
        if far {
            mm.walk_target.set(WalkTarget::block(p, speed, close));
        }
    }
    true
}

pub(super) fn set_hidden_state(m: &mut Mob, cx: &Bx, hidden: &mut i32) -> bool {
    let now = cx.now;
    let mm = mem(m);
    let (Some(place), Some(heard)) = (mm.hiding_place.value(), mm.heard_bell_time.value()) else {
        return false;
    };
    let timed_out = heard + 300 <= now;
    if *hidden <= 300 && !timed_out {
        if dist_sqr(place, block_of(m.position)) < 9 {
            *hidden += 1;
        }
    } else {
        let mm = mem(m);
        mm.heard_bell_time.clear();
        mm.hiding_place.clear();
        brain_mut(m).update_from_schedule(cx.w.game_time, cx.w.day_time);
        *hidden = 0;
    }
    true
}
