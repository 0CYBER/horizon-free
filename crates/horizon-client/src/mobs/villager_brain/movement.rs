//! Walk targets and navigation at behaviour start.
use super::{
    Bx, ItemEntity, LegacyRandom, Mob, MobWorld, Path, PathNode, PoiMem, RandomSource, Tracker,
    WalkTarget, block_of, cant_reach, closer_to_center, closest_section, compute_path,
    interact_with_doors, mem, no_blocks_above, reached, sections_to_village, village_sections,
    wanted_item_target,
};

pub(super) fn path_to_target(
    m: &mut Mob,
    w: &MobWorld,
    now: i64,
    cooldown: &mut i32,
    path: &mut Option<Path>,
    speed: &mut f32,
) -> Option<WalkTarget> {
    let mm = mem(m);
    if mm.path.present() || !mm.walk_target.present() {
        return None;
    }
    // checkExtraStartConditions
    if *cooldown > 0 {
        *cooldown -= 1;
        return None;
    }
    let walk = mm.walk_target.value().unwrap();
    let reached = reached(m, w, &walk);
    if !reached && compute_path(m, w, now, &walk, path, speed, cant_reach) {
        return Some(walk);
    }
    let mm = mem(m);
    mm.walk_target.clear();
    if reached {
        mm.cant_reach_walk_target_since.clear();
    }
    None
}

pub(super) fn interact_with_door(
    m: &mut Mob,
    cx: &mut Bx,
    last_node: &mut Option<PathNode>,
    cooldown: &mut i32,
) -> bool {
    if !mem(m).path.present() {
        return false;
    }
    let (from, next) = {
        let Some(path) = m.ai.nav.path.as_ref() else {
            return false;
        };
        if path.next == 0 || path.is_done() {
            return false;
        }
        let next = path.next_node();
        if *last_node == Some(next) {
            *cooldown = 20;
        } else {
            *cooldown -= 1;
            if *cooldown > 0 {
                return false;
            }
        }
        *last_node = Some(next);
        (path.nodes[path.next - 1], next)
    };
    interact_with_doors(m, cx, from, next);
    true
}

pub(super) fn go_to_wanted_item(m: &mut Mob) -> bool {
    // `GoToWantedItem.create`: `body.canPickUpLoot()` and
    // `item.closerThan(body, 4)`.
    let Some(at) = wanted_item_target(m) else {
        return false;
    };
    let mm = mem(m);
    if mm.walk_target.present() {
        return false;
    }
    // The item's eye height is 0.2125.
    mm.look_target.set(Tracker::Point([
        at[0],
        at[1] + ItemEntity::EYE_HEIGHT,
        at[2],
    ]));
    mm.walk_target.set(WalkTarget {
        target: Tracker::Point(at),
        speed: 0.5,
        close: 0,
    });
    true
}

pub(super) fn village_bound_stroll(
    m: &mut Mob,
    w: &MobWorld,
    speed: f32,
    xz: i32,
    y: i32,
    running: &mut bool,
) -> bool {
    if mem(m).walk_target.present() {
        return false;
    }
    let here = block_of(m.position);
    let section = [here[0] >> 4, here[1] >> 4, here[2] >> 4];
    let villages = village_sections(m, w);
    let pos = if sections_to_village(&villages, section) <= 1 {
        m.land_random_pos(w, xz, y)
    } else {
        let best = closest_section(&villages, section, 2);
        if best != section {
            let to = [
                f64::from(best[0] * 16 + 8) + 0.5,
                f64::from(best[1] * 16 + 8),
                f64::from(best[2] * 16 + 8) + 0.5,
            ];
            m.default_random_pos_towards(w, xz, y, to, f64::from(std::f32::consts::FRAC_PI_2))
        } else {
            m.land_random_pos(w, xz, y)
        }
    };
    mem(m)
        .walk_target
        .set_opt(pos.map(|p| WalkTarget::point(p, speed, 0)));
    *running = true;
    true
}

pub(super) fn walk_to_look_target(m: &mut Mob) -> bool {
    let mm = mem(m);
    if mm.walk_target.present() {
        return false;
    }
    let Some(look) = mm.look_target.value() else {
        return false;
    };
    mm.walk_target.set(WalkTarget {
        target: look,
        speed: 0.5,
        close: 2,
    });
    true
}

pub(super) fn stroll_around_poi(
    m: &mut Mob,
    w: &MobWorld,
    now: i64,
    which: PoiMem,
    max_dist: i32,
    next_ok: &mut i64,
) -> bool {
    let Some(site) = which.get(m) else {
        return false;
    };
    if !closer_to_center(site, m.position, f64::from(max_dist)) {
        return false;
    }
    if now <= *next_ok {
        return true;
    }
    let pos = m.land_random_pos(w, 8, 6);
    mem(m)
        .walk_target
        .set_opt(pos.map(|p| WalkTarget::point(p, 0.4, 1)));
    *next_ok = now + 180;
    true
}

pub(super) fn stroll_to_poi(m: &mut Mob, now: i64, next_ok: &mut i64) -> bool {
    let Some(site) = mem(m).job_site.value() else {
        return false;
    };
    if !closer_to_center(site, m.position, 10.0) {
        return false;
    }
    if now <= *next_ok {
        return true;
    }
    mem(m).walk_target.set(WalkTarget::block(site, 0.4, 1));
    *next_ok = now + 80;
    true
}

pub(super) fn stroll_to_poi_list(
    m: &mut Mob,
    cx: &mut Bx,
    next_ok: &mut i64,
    running: &mut bool,
) -> bool {
    let now = cx.now;
    let mm = mem(m);
    let (Some(list), Some(site)) = (mm.secondary_job_site.value(), mm.job_site.value()) else {
        return false;
    };
    if list.is_empty() {
        return false;
    }
    let target = list[cx
        .level
        .random()
        .next_int_bound(list.len() as i32)
        .unwrap_or(0) as usize];
    if !closer_to_center(site, m.position, 6.0) {
        return false;
    }
    if now > *next_ok {
        mem(m).walk_target.set(WalkTarget::block(target, 0.5, 1));
        *next_ok = now + 100;
    }
    *running = true;
    true
}

pub(super) fn inside_brownian_walk(m: &mut Mob, w: &MobWorld, random: &mut LegacyRandom) -> bool {
    if mem(m).walk_target.present() {
        return false;
    }
    let here = block_of(m.position);
    if w.can_see_sky(here[0], here[1], here[2]) {
        return false;
    }
    let mut poses = Vec::new();
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                poses.push([here[0] + x, here[1] + y, here[2] + z]);
            }
        }
    }
    // Collections.shuffle (its own random).
    for i in (1..poses.len()).rev() {
        let j = random.next_int_bound(i as i32 + 1).unwrap_or(0) as usize;
        poses.swap(i, j);
    }
    if let Some(p) = poses
        .into_iter()
        .find(|p| !w.can_see_sky(p[0], p[1], p[2]) && w.solid(p[0], p[1], p[2]))
    {
        mem(m).walk_target.set(WalkTarget::block(p, 0.5, 0));
    }
    true
}

pub(super) fn go_to_closest_village(m: &mut Mob, w: &MobWorld, running: &mut bool) -> bool {
    if mem(m).walk_target.present() {
        return false;
    }
    let villages = village_sections(m, w);
    let section_of = |p: [i32; 3]| [p[0] >> 4, p[1] >> 4, p[2] >> 4];
    let here = sections_to_village(&villages, section_of(block_of(m.position)));
    if here <= 1 {
        return false;
    }
    let mut target = None;
    for _ in 0..5 {
        let pos = m.land_random_pos_scored(w, 15, 7, |p| {
            -f64::from(sections_to_village(&villages, section_of(p)))
        });
        if let Some(p) = pos {
            let b = [
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            ];
            let d = sections_to_village(&villages, section_of(b));
            if d < here {
                target = Some(p);
                break;
            }
            if d == here {
                target = Some(p);
            }
        }
    }
    if let Some(p) = target {
        mem(m).walk_target.set(WalkTarget::point(p, 0.5, 4));
    }
    *running = true;
    true
}

pub(super) fn move_to_sky_seeing_spot(m: &mut Mob, w: &MobWorld, speed: f32) -> bool {
    if mem(m).walk_target.present() {
        return false;
    }
    let here = block_of(m.position);
    if w.can_see_sky(here[0], here[1], here[2]) {
        return false;
    }
    for _ in 0..10 {
        let p = [
            here[0] + m.random.next_int_bound(20).unwrap_or(0) - 10,
            here[1] + m.random.next_int_bound(6).unwrap_or(0) - 3,
            here[2] + m.random.next_int_bound(20).unwrap_or(0) - 10,
        ];
        if no_blocks_above(m, w, p) {
            mem(m).walk_target.set(WalkTarget::block(p, speed, 0));
            break;
        }
    }
    true
}
