//! Claiming points of interest and starting work at job sites and on crops.
use super::{
    Act, Bx, Mob, MobEvent, PoiFilter, RandomSource, Retry, Timed, Tracker, WalkTarget,
    bonemeal_target, brain_mut, closer_to_center, crossed_period, farmland_around, happy_particles,
    mem, pick_bonemeal_crop, pick_farmland, play_work_sound, poi_at, pois_in_range,
    pois_scan_order, restock_if_due,
};
use crate::mobs::villager;

pub(super) fn go_to_potential_job_site(m: &mut Mob, cx: &mut Bx, t: &mut Timed) -> bool {
    if !mem(m).potential_job_site.present() {
        return false;
    }
    let a = brain_mut(m).activity;
    if !matches!(a, Act::Idle | Act::Work | Act::Play) {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    true
}

pub(super) fn work_at_poi(
    m: &mut Mob,
    cx: &mut Bx,
    t: &mut Timed,
    last_check: &mut i64,
    composter: bool,
) -> bool {
    let now = cx.now;
    let mm = mem(m);
    let Some(site) = mm.job_site.value() else {
        return false;
    };
    if now - *last_check < 300 {
        return false;
    }
    if cx.level.random().next_int_bound(2).unwrap_or(0) != 0 {
        return false;
    }
    *last_check = now;
    if !closer_to_center(site, m.position, 1.73) {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    // start
    let mm = mem(m);
    mm.last_worked_at_poi.set(now);
    mm.look_target.set(Tracker::Block(site));
    play_work_sound(m, cx);
    // WorkAtComposter.useWorkstation, before the restock.
    if composter {
        cx.events.push(MobEvent::WorkAtComposter {
            mob: m.id,
            pos: site,
        });
    }
    restock_if_due(m, cx.w, cx.events);
    true
}

pub(super) fn harvest_farmland(
    m: &mut Mob,
    cx: &mut Bx,
    t: &mut Timed,
    next_ok: i64,
    target: &mut Option<[i32; 3]>,
    valid: &mut Vec<[i32; 3]>,
) -> bool {
    let now = cx.now;
    let mm = mem(m);
    if mm.look_target.present() || mm.walk_target.present() || !mm.secondary_job_site.present() {
        return false;
    }
    if !cx.w.can_grief(m.id) || !villager::is_farmer(m) {
        return false;
    }
    *valid = farmland_around(m, cx.w);
    *target = pick_farmland(valid, cx);
    let Some(p) = *target else { return false };
    t.begin(cx.level.random(), cx.now);
    if now > next_ok {
        let mm = mem(m);
        mm.look_target.set(Tracker::Block(p));
        mm.walk_target.set(WalkTarget::block(p, 0.5, 1));
    }
    true
}

pub(super) fn use_bonemeal(
    m: &mut Mob,
    cx: &mut Bx,
    t: &mut Timed,
    next_work: &mut i64,
    last_session: i64,
    worked: &mut i32,
    crop: &mut Option<[i32; 3]>,
) -> bool {
    let mm = mem(m);
    if mm.look_target.present() || mm.walk_target.present() {
        return false;
    }
    // Checked every 10 ticks, and not within 160 ticks of the last session.
    // Checking whether `(age - delta, age]` crossed a 10-tick boundary
    // matches `age % 10 == 0` when `delta == 1` and avoids phase-lock/stretch under DAB.
    let age = i64::from(m.age);
    if !crossed_period(age, cx.delta, 10) || (last_session != 0 && last_session + 160 > age) {
        return false;
    }
    if villager::ext(m).is_none_or(|e| e.count_item("minecraft:bone_meal") == 0) {
        return false;
    }
    *crop = pick_bonemeal_crop(m, cx);
    if crop.is_none() {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    bonemeal_target(m, *crop);
    m.extra.set_main_hand(Some("minecraft:bone_meal".into()));
    *next_work = cx.now;
    *worked = 0;
    true
}

pub(super) fn acquisition_due(
    m: &mut Mob,
    cx: &mut Bx,
    poi: PoiFilter,
    only_adult: bool,
    next: &mut i64,
) -> bool {
    let now = cx.now;
    let mm = mem(m);
    let (target_present, validate_present) = match poi {
        PoiFilter::Acquirable => (mm.potential_job_site.present(), mm.job_site.present()),
        PoiFilter::Home => (mm.home.present(), false),
        PoiFilter::Meeting => (mm.meeting_point.present(), false),
        PoiFilter::Held => unreachable!(),
    };
    if target_present || validate_present {
        return false;
    }
    if only_adult && m.is_baby() {
        return false;
    }
    if *next == 0 {
        *next = cx.w.game_time + i64::from(cx.level.random().next_int_bound(20).unwrap_or(0));
        return false;
    }
    if cx.w.game_time < *next {
        return false;
    }
    *next = now + 20 + i64::from(cx.level.random().next_int_bound(20).unwrap_or(0));
    true
}

pub(super) fn acquire_poi(
    m: &mut Mob,
    cx: &mut Bx,
    filter: PoiFilter,
    poi: PoiFilter,
    event: bool,
    retries: &mut Vec<([i32; 3], Retry)>,
    running: &mut bool,
) -> bool {
    let now = cx.now;
    retries.retain(|(_, r)| now - r.previous < 400);
    let w = cx.w;
    let mut found = pois_in_range(m, w, filter, 48, |_| true);
    // The cache test runs on every candidate, in scan order.
    let mut keep = Vec::new();
    {
        let order = pois_scan_order(m, &found);
        for idx in order {
            let p = found[idx].1;
            let ok = match retries.iter_mut().find(|(q, _)| *q == p) {
                None => true,
                Some((_, r)) => {
                    if now >= r.next {
                        r.mark(cx, now);
                        true
                    } else {
                        false
                    }
                }
            };
            if ok {
                keep.push(idx);
            }
        }
    }
    found = found
        .into_iter()
        .enumerate()
        .filter(|(i, _)| keep.contains(i))
        .map(|(_, f)| f)
        .collect();
    found.truncate(5);
    if poi == PoiFilter::Home {
        found.retain(|(_, p)| w.prop(p[0], p[1], p[2], "occupied") != Some("true"));
    }
    let path = if found.is_empty() {
        None
    } else {
        let range = found
            .iter()
            .map(|(t, _)| t.valid_range())
            .max()
            .unwrap_or(1)
            .max(1);
        let targets: Vec<[i32; 3]> = found.iter().map(|(_, p)| *p).collect();
        m.create_path_to_any(w, &targets, range)
    };
    if let Some(path) = path.filter(|p| p.reached) {
        let target = path.target;
        if poi_at(w, target[0], target[1], target[2]).is_some() {
            let key = match poi {
                PoiFilter::Acquirable => "minecraft:potential_job_site",
                PoiFilter::Home => "minecraft:home",
                PoiFilter::Meeting => "minecraft:meeting_point",
                PoiFilter::Held => unreachable!(),
            };
            let mm = mem(m);
            match poi {
                PoiFilter::Acquirable => mm.potential_job_site.set(target),
                PoiFilter::Home => mm.home.set(target),
                PoiFilter::Meeting => mm.meeting_point.set(target),
                PoiFilter::Held => unreachable!(),
            }
            villager::ext_mut(m).released_pois.retain(|p| *p != target);
            villager::clear_memory_dimension(m, key);
            if event {
                happy_particles(m, cx);
            }
            retries.clear();
        }
    } else {
        for (_, p) in &found {
            if !retries.iter().any(|(q, _)| q == p) {
                let r = Retry::new(cx, now);
                retries.push((*p, r));
            }
        }
    }
    *running = true;
    true
}
