//! Starting interactions with players, other villagers and nearby mobs.
use super::{
    Bx, Interact, LookAt, Mem, Mob, MobWorld, RandomSource, Species, Timed, Tracker, WalkTarget,
    Who, breeding_possible, closer_to_center, find_closest, follow_trading_condition,
    follow_trading_player, hero_visible, lock_gaze, mem, sections_to_village,
    show_trades_condition, village_sections, villager_target_valid,
};
use crate::mobs::villager;

pub(super) fn follow_player(m: &mut Mob, cx: &mut Bx, t: &mut Timed) -> bool {
    if !follow_trading_condition(m, cx.w) {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    follow_trading_player(m);
    true
}

pub(super) fn give_gift_to_hero(
    m: &mut Mob,
    cx: &mut Bx,
    t: &mut Timed,
    until_next: &mut i32,
    given: &mut bool,
    started: &mut i64,
) -> bool {
    let now = cx.now;
    if !mem(m).nearest_visible_player.present() {
        return false;
    }
    if !hero_visible(m, cx.w) {
        return false;
    }
    if *until_next > 0 {
        *until_next -= 1;
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    *given = false;
    *started = now;
    let mm = mem(m);
    mm.interaction_target.set(Who::Player);
    mm.look_target.set(Tracker::Entity(Who::Player, true));
    true
}

pub(super) fn show_trades(
    m: &mut Mob,
    cx: &mut Bx,
    t: &mut Timed,
    look_time: &mut i32,
    cycle: &mut i32,
    index: &mut usize,
) -> bool {
    if !mem(m).interaction_target.present() || !show_trades_condition(m, cx.w) {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    // start
    if let Some(target) = mem(m).interaction_target.value() {
        mem(m).look_target.set(Tracker::Entity(target, true));
    }
    *cycle = 0;
    *index = 0;
    *look_time = 40;
    true
}

pub(super) fn trade_with_villager(m: &mut Mob, cx: &mut Bx, t: &mut Timed) -> bool {
    let mm = mem(m);
    if !mm.interaction_target.present() || !mm.visible_mobs.present() {
        return false;
    }
    if !villager_target_valid(m, cx.w, Mem::InteractionTarget) {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    let target = mem(m).interaction_target.value().unwrap();
    lock_gaze(m, target, cx);
    true
}

pub(super) fn make_love(m: &mut Mob, cx: &mut Bx, t: &mut Timed, birth: &mut i64) -> bool {
    let now = cx.now;
    let mm = mem(m);
    if !mm.breed_target.present() || !mm.visible_mobs.present() {
        return false;
    }
    if !breeding_possible(m, cx.w) {
        return false;
    }
    t.begin(cx.level.random(), cx.now);
    let target = mem(m).breed_target.value().unwrap();
    lock_gaze(m, target, cx);
    *birth = now + 275 + i64::from(m.random.next_int_bound(50).unwrap_or(0));
    true
}

pub(super) fn interact_with(m: &mut Mob, w: &MobWorld, kind: Interact) -> bool {
    let mm = mem(m);
    if mm.walk_target.present() || !mm.visible_mobs.present() {
        return false;
    }
    if kind == Interact::BreedVillager && !villager::can_breed_in(m, w) {
        return false;
    }
    let valid = move |who: Who| -> bool {
        let Who::Mob(id) = who else { return false };
        let Some(s) = w.seen(id) else { return false };
        match kind {
            Interact::Villager => s.species == Species::Villager,
            Interact::BreedVillager => s.species == Species::Villager && s.in_love,
            Interact::Cat => s.species == Species::Cat,
        }
    };
    if find_closest(m, w, |_, who| valid(who)).is_none() {
        return false;
    }
    if let Some(t) = find_closest(m, w, |m, who| {
        valid(who)
            && w.target_info(who)
                .is_some_and(|t| t.position.distance_squared(m.position) <= 64.0)
    }) {
        let mm = mem(m);
        if kind == Interact::BreedVillager {
            mm.breed_target.set(t);
        } else {
            mm.interaction_target.set(t);
        }
        mm.look_target.set(Tracker::Entity(t, true));
        mm.walk_target.set(WalkTarget {
            target: Tracker::Entity(t, false),
            speed: 0.5,
            close: 2,
        });
    }
    true
}

pub(super) fn set_look_and_interact(m: &mut Mob, w: &MobWorld) -> bool {
    let mm = mem(m);
    if mm.interaction_target.present() || !mm.visible_mobs.present() {
        return false;
    }
    let found = find_closest(m, w, |m, who| {
        who == Who::Player
            && w.target_info(who)
                .is_some_and(|t| t.position.distance_squared(m.position) <= 16.0)
    });
    let Some(t) = found else { return false };
    let mm = mem(m);
    mm.interaction_target.set(t);
    mm.look_target.set(Tracker::Entity(t, true));
    true
}

pub(super) fn look_at_entity(m: &mut Mob, w: &MobWorld, what: LookAt) -> bool {
    let mm = mem(m);
    if mm.look_target.present() || !mm.visible_mobs.present() {
        return false;
    }
    let found = find_closest(m, w, |m, who| {
        let ok = match (what, who) {
            (LookAt::Player, Who::Player) => true,
            (LookAt::Species(sp), Who::Mob(id)) => w.seen(id).is_some_and(|s| s.species == sp),
            (LookAt::Category(c), Who::Mob(id)) => w.seen(id).is_some_and(|s| s.category == c),
            _ => false,
        };
        ok && w
            .target_info(who)
            .is_some_and(|t| t.position.distance_squared(m.position) <= 64.0)
    });
    let Some(t) = found else { return false };
    mem(m).look_target.set(Tracker::Entity(t, true));
    true
}

pub(super) fn socialize_at_bell(m: &mut Mob, cx: &mut Bx) -> bool {
    let mm = mem(m);
    let Some(bell) = mm.meeting_point.value() else {
        return false;
    };
    if !mm.visible_mobs.present() || mm.interaction_target.present() {
        return false;
    }
    let w = cx.w;
    let is_villager = |who: Who| matches!(who, Who::Mob(id) if w.seen(id).is_some_and(|s| s.species == Species::Villager));
    if cx.level.random().next_int_bound(100).unwrap_or(1) != 0
        || !closer_to_center(bell, m.position, 4.0)
        || find_closest(m, w, |_, who| is_villager(who)).is_none()
    {
        return false;
    }
    if let Some(t) = find_closest(m, w, |m, who| {
        is_villager(who)
            && w.target_info(who)
                .is_some_and(|i| i.position.distance_squared(m.position) <= 32.0)
    }) {
        let mm = mem(m);
        mm.interaction_target.set(t);
        mm.look_target.set(Tracker::Entity(t, true));
        mm.walk_target.set(WalkTarget {
            target: Tracker::Entity(t, false),
            speed: 0.3,
            close: 1,
        });
    }
    true
}

pub(super) fn play_tag(m: &mut Mob, cx: &mut Bx) -> bool {
    let mm = mem(m);
    let Some(friends) = mm.visible_villager_babies.value() else {
        return false;
    };
    if mm.walk_target.present() {
        return false;
    }
    if cx.level.random().next_int_bound(10).unwrap_or(0) != 0 {
        return false;
    }
    // What a friend chases is its INTERACTION_TARGET.
    let chasing = |who: Who| match who {
        Who::Mob(id) => {
            cx.w.seen(id)
                .and_then(|s| s.villager.as_ref())
                .and_then(|v| v.interaction_target)
        }
        Who::Player => None,
    };
    let me = Who::Mob(m.id);
    if !friends.iter().any(|&f| chasing(f) == Some(me)) {
        // The kid chased by the fewest (one to five) chasers, else any friend.
        let mut chased: Vec<(Who, i32)> = Vec::new();
        for &f in &friends {
            if let Some(c) = chasing(f) {
                match chased.iter_mut().find(|(k, _)| *k == c) {
                    Some(e) => e.1 += 1,
                    None => chased.push((c, 1)),
                }
            }
        }
        let target = chased
            .iter()
            .filter(|(_, n)| *n > 0 && *n <= 5)
            .min_by_key(|(_, n)| *n)
            .map(|&(k, _)| k)
            .or_else(|| friends.first().copied());
        if let Some(kid) = target {
            let mm = mem(m);
            mm.interaction_target.set(kid);
            mm.look_target.set(Tracker::Entity(kid, true));
            mm.walk_target.set(WalkTarget {
                target: Tracker::Entity(kid, false),
                speed: 0.6,
                close: 1,
            });
        }
    } else {
        // Chased: run to a spot inside the village.
        let villages = village_sections(m, cx.w);
        for _ in 0..10 {
            let Some(p) = m.land_random_pos(cx.w, 20, 8) else {
                continue;
            };
            let at = [
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            ];
            let section = [at[0] >> 4, at[1] >> 4, at[2] >> 4];
            if sections_to_village(&villages, section) <= 1 {
                mem(m).walk_target.set(WalkTarget::point(p, 0.6, 0));
                break;
            }
        }
    }
    true
}
