// Included in villager_brain.rs: brain sensors (living, players, bed, hurt, babies, golem).
fn tick_sensors(
    m: &mut Mob,
    w: &MobWorld,
    lr: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
    delta: i64,
) {
    for i in 0..9 {
        let fire = {
            let b = brain_mut(m);
            b.sensors[i] -= delta;
            if b.sensors[i] <= 0 {
                let rate = SENSOR_RATES[i];
                // Carry elapsed ticks past the due tick into the next period under DAB (`delta > 1`),
                // while keeping vanilla's full-rate reset at `delta == 1` (e.g. a sensor initialized to 0).
                let over = if delta > 1 { (-b.sensors[i]) % rate } else { 0 };
                b.sensors[i] = rate - over;
                true
            } else {
                false
            }
        };
        if !fire {
            continue;
        }
        match i {
            0 => sense_living(m, w),
            1 => sense_players(m, w, events),
            2 => brain_mut(m).scan_items = true,
            3 => sense_bed(m, w, lr),
            4 => sense_hurt(m, w),
            5 => sense_hostiles(m, w),
            6 => sense_babies(m, w),
            7 => sense_secondary(m, w),
            _ => sense_golem(m, w),
        }
    }
}
const FOLLOW_RANGE: f64 = 16.0;
/// `NearestLivingEntitySensor`: everything alive within the follow range,
/// nearest first.
fn sense_living(m: &mut Mob, w: &MobWorld) {
    // Refill the two memories' own lists (the visible cache starts empty,
    // as a fresh `NearestVisibleLivingEntities`): same contents and order
    // as building both from the scan, without allocating or cloning.
    let (mut mobs_buf, mut visible) = {
        let mm = mem(m);
        (
            mm.mobs.take().unwrap_or_default(),
            mm.visible_mobs.take().unwrap_or_default(),
        )
    };
    visible.cache.clear();
    super::brain::living_near_into(m, w, &mut visible.list);
    mobs_buf.clear();
    mobs_buf.extend_from_slice(&visible.list);
    let mm = mem(m);
    mm.mobs.set_list(mobs_buf);
    mm.visible_mobs.set(visible);
}
/// The visible-entities memory's line-of-sight test, cached per memory.
fn visible_test(m: &mut Mob, w: &MobWorld, who: Who) -> bool {
    if let Some(v) = mem_ref(m).and_then(|mm| mm.visible_mobs.get()) {
        if let Some(&(_, r)) = v.cache.iter().find(|(k, _)| *k == who) {
            return r;
        }
    } else {
        return false;
    }
    let r = targetable(m, w, who);
    if let Some(v) = mem(m).visible_mobs.v.as_mut() {
        v.cache.push((who, r));
    }
    r
}
/// `NearestVisibleLivingEntities.findClosest`: walks the list by index
/// (copying each `Who` out) instead of cloning it, so the mutable
/// visibility cache can be filled as it goes; the order and the first
/// match are the same.
fn find_closest(m: &mut Mob, w: &MobWorld, filter: impl Fn(&Mob, Who) -> bool) -> Option<Who> {
    let n = mem_ref(m)?.visible_mobs.get()?.list.len();
    for i in 0..n {
        let who = mem_ref(m)?.visible_mobs.get()?.list[i];
        if filter(m, who) && visible_test(m, w, who) {
            return Some(who);
        }
    }
    None
}
/// `NearestVisibleLivingEntities.contains(entity)`.
fn visible_contains(m: &mut Mob, w: &MobWorld, who: Who) -> bool {
    let Some(list) = mem_ref(m)
        .and_then(|mm| mm.visible_mobs.get())
        .map(|v| v.list.contains(&who))
    else {
        return false;
    };
    list && visible_test(m, w, who)
}
/// `PlayerSensor`, over every player of the level (`MobWorld::sense_players`).
fn sense_players(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let range = m.attrs.follow_range;
    let found = w.sense_players(
        m,
        range,
        false,
        events,
        |m, w| targetable(m, w, Who::Player),
        |m, w| m.can_target_player(w, FOLLOW_RANGE, true),
    );
    let player = |on: bool| on.then_some(Who::Player);
    let mm = mem(m);
    mm.nearest_players
        .set_list(player(found.near).into_iter().collect());
    mm.nearest_visible_player.set_opt(player(found.visible));
    mm.nearest_visible_targetable_players
        .set_list(player(found.attackable).into_iter().collect());
    mm.nearest_visible_targetable_player
        .set_opt(player(found.attackable));
}
/// `NearestBedSensor`: babies remember the nearest reachable bed, trying
/// at most four beds a scan and skipping the ones tried lately.
fn sense_bed(m: &mut Mob, w: &MobWorld, lr: &mut LevelRandom) {
    if !m.is_baby() {
        return;
    }
    let last_update = w.game_time + i64::from(lr.next_int_bound(20).unwrap_or(0));
    let homes = homes_in_range(m, w, 48);
    let mut cache = std::mem::take(&mut brain_mut(m).bed_cache);
    let mut tried = 0;
    let mut targets = Vec::new();
    for &p in &homes {
        if cache.iter().any(|(q, _)| *q == p) {
            continue;
        }
        tried += 1;
        if tried >= 5 {
            continue;
        }
        cache.push((p, last_update + 40));
        targets.push(p);
    }
    let path = if targets.is_empty() {
        None
    } else {
        m.create_path_to_any(w, &targets, 1)
    };
    // createPath hands back the current path when it still heads for a
    // target position it was asked: only a bed (a POI) counts.
    if let Some(path) = path.filter(|p| p.reached) {
        if homes.contains(&path.target) {
            mem(m).nearest_bed.set(path.target);
        }
    } else if tried < 5 {
        cache.retain(|(_, until)| *until >= last_update);
    }
    brain_mut(m).bed_cache = cache;
}
/// `HurtBySensor`: the last damage (forgotten 40 ticks after) and who did it.
fn sense_hurt(m: &mut Mob, w: &MobWorld) {
    // LivingEntity.getLastDamageSource: forgotten 40 ticks after the hit.
    let age = i64::from(m.age);
    let last = m
        .last_damage
        .as_ref()
        .filter(|(_, t)| age - t <= 40)
        .map(|(d, t)| (d.attacker, *t));
    let mm = mem(m);
    if let Some((by, t)) = last {
        mm.hurt_by.set(t);
        if let Some(by) = by {
            mm.hurt_by_entity.set(by);
        }
    } else {
        mm.hurt_by.clear();
    }
    if let Some(who) = mm.hurt_by_entity.value()
        && !w.target_info(who).is_some_and(|t| t.alive)
    {
        mm.hurt_by_entity.clear();
    }
}

fn sense_babies(m: &mut Mob, w: &MobWorld) {
    let n = mem_ref(m)
        .and_then(|mm| mm.visible_mobs.get())
        .map_or(0, |v| v.list.len());
    let mut babies = Vec::new();
    for i in 0..n {
        let Some(who) = mem_ref(m)
            .and_then(|mm| mm.visible_mobs.get())
            .map(|v| v.list[i])
        else {
            break;
        };
        let Who::Mob(id) = who else { continue };
        if w.seen(id)
            .is_some_and(|s| s.species == Species::Villager && s.baby)
            && visible_test(m, w, who)
        {
            babies.push(who);
        }
    }
    mem(m).visible_villager_babies.set_list(babies);
}

/// `GolemSensor`.
fn sense_golem(m: &mut Mob, w: &MobWorld) {
    let golem = mem_ref(m)
        .and_then(|mm| mm.mobs.get())
        .is_some_and(|list| {
            list.iter().any(|who| {
                matches!(who, Who::Mob(id) if w.seen(*id).is_some_and(|s| s.species == Species::IronGolem))
            })
        });
    if golem {
        mem(m).golem_detected_recently.set_ttl(true, 599);
    }
}

/// `UseBonemeal.tick` after `BoneMealItem.growCrop` grew the crop the
/// villager worked on: in the same tick the next crop (`crop`, picked by the
/// caller with [`pick_bonemeal_crop_at`] as it stands after the growth)
/// becomes the target, and the next work cycle is 40 ticks away.
pub fn bonemeal_grown(m: &mut Mob, now: i64, crop: Option<[i32; 3]>) {
    // `UseBonemeal` runs inside its activity's `RunOne` gate, so the update
    // walks into gate kids as the tick does.
    fn apply(b: &mut B, now: i64, crop: Option<[i32; 3]>) -> bool {
        match b {
            B::UseBonemeal {
                next_work,
                crop: current,
                ..
            } => {
                *current = crop;
                *next_work = now + 40;
                true
            }
            B::Gate(g) => g.kids.iter_mut().any(|k| apply(&mut k.0, now, crop)),
            _ => false,
        }
    }
    let applied = brain_mut(m)
        .list
        .iter_mut()
        .any(|entry| apply(&mut entry.b, now, crop));
    if applied {
        bonemeal_target(m, crop);
    }
}

/// `GolemSensor.golemDetected`: a golem was summoned near this villager;
/// for 599 ticks it wants no other.
pub fn golem_detected(m: &mut Mob, now: i64) {
    let b = brain_mut(m);
    b.mem.golem_detected_recently.set_ttl(true, 599);
    b.golem_detected_at = Some(now);
    // What `sync` derives from the memory.
    super::villager::ext_mut(m).golem_until = now + 599 + 1;
}
