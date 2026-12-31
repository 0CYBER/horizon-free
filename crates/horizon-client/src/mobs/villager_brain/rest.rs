//! Starting and ending sleep, finding a home and jumping on beds.
use super::{
    Act, Bx, Mob, RandomSource, Timed, WalkTarget, block_of, brain_mut, close_doors,
    closer_to_center, dist_sqr, homes_in_range, mem,
};
use crate::mobs::villager;

pub(super) fn jump_on_bed(
    m: &mut Mob,
    cx: &mut Bx,
    t: &mut Timed,
    bed: &mut Option<[i32; 3]>,
    time_left: &mut i32,
    jumps: &mut i32,
    cooldown: &mut i32,
) -> bool {
    let mm = mem(m);
    let Some(nearest) = mm.nearest_bed.value() else {
        return false;
    };
    if mm.walk_target.present() || !m.is_baby() {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    *bed = Some(nearest);
    *time_left = 100;
    *jumps = 3 + cx.level.random().next_int_bound(4).unwrap_or(0);
    *cooldown = 0;
    mem(m).walk_target.set(WalkTarget::block(nearest, 0.5, 0));
    true
}

pub(super) fn wake_up(m: &mut Mob, cx: &mut Bx) -> bool {
    let now = cx.now;
    if !brain_mut(m).is_active(Act::Rest) && villager::sleeping(m) {
        villager::stop_sleeping(m, cx.w, cx.events);
        mem(m).last_woken.set(now);
        true
    } else {
        false
    }
}

pub(super) fn sleep_in_bed(m: &mut Mob, cx: &mut Bx, t: &mut Timed, next_ok: i64) -> bool {
    let now = cx.now;
    if m.extra.mount.is_some() {
        return false;
    }
    let mm = mem(m);
    let Some(home) = mm.home.value() else {
        return false;
    };
    if let Some(woken) = mm.last_woken.value() {
        let since = cx.w.game_time - woken;
        if since > 0 && since < 100 {
            return false;
        }
    }
    let w = cx.w;
    if !(closer_to_center(home, m.position, 2.0)
        && w.has_tag(
            "minecraft:villagers_can_sleep_on_bed",
            w.block_name(home[0], home[1], home[2]),
        )
        && w.prop(home[0], home[1], home[2], "occupied") != Some("true"))
    {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    if now > next_ok {
        close_doors(m, cx, None, None);
        if villager::start_sleeping(m, home, w, cx.events) {
            mem(m).last_slept.set(now);
        }
        let mm = mem(m);
        mm.walk_target.clear();
        mm.cant_reach_walk_target_since.clear();
    }
    true
}

pub(super) fn closest_home_as_walk_target(
    m: &mut Mob,
    cx: &mut Bx,
    last_update: &mut i64,
    cache: &mut Vec<([i32; 3], i64)>,
    running: &mut bool,
) -> bool {
    let mm = mem(m);
    if mm.walk_target.present() || mm.home.present() {
        return false;
    }
    if cx.w.game_time - *last_update < 20 {
        return false;
    }
    let w = cx.w;
    let here = block_of(m.position);
    let homes = homes_in_range(m, w, 48);
    let Some(closest) = homes.iter().min_by_key(|p| dist_sqr(**p, here)).copied() else {
        return false;
    };
    if dist_sqr(closest, here) <= 4 {
        return false;
    }
    let mut tried = 0;
    *last_update = cx.w.game_time + i64::from(cx.level.random().next_int_bound(20).unwrap_or(0));
    let mut targets = Vec::new();
    for p in homes {
        if cache.iter().any(|(q, _)| *q == p) {
            continue;
        }
        tried += 1;
        if tried >= 5 {
            continue;
        }
        cache.push((p, *last_update + 40));
        targets.push(p);
    }
    let path = if targets.is_empty() {
        None
    } else {
        m.create_path_to_any(w, &targets, 1)
    };
    if let Some(path) = path.filter(|p| p.reached) {
        mem(m)
            .walk_target
            .set(WalkTarget::block(path.target, 0.5, 1));
    } else if tried < 5 {
        let limit = *last_update;
        cache.retain(|(_, until)| *until >= limit);
    }
    *running = true;
    true
}
