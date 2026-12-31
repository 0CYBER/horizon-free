// Included in villager_brain.rs: shared behaviour helpers (pathing, trading, breeding, doors, sounds).
fn ceil_multiple(now: i64, period: i64) -> i64 {
    let rem = now.rem_euclid(period);
    if rem == 0 { now } else { now + (period - rem) }
}
fn next_multiple(now: i64, period: i64) -> i64 {
    now + (period - now.rem_euclid(period))
}
fn crossed_period(t: i64, delta: i64, period: i64) -> bool {
    t.div_euclid(period) != t.saturating_sub(delta).div_euclid(period)
}
fn manhattan_sq(a: [i32; 3], b: [i32; 3]) -> i64 {
    super::brain::dist_sqr(a, b)
}
fn same_path(a: Option<&Path>, b: Option<&Path>) -> bool {
    super::brain::same_path(a, b)
}
/// `Swim`: deeper than the jump threshold, or in lava.
fn swim_condition(m: &Mob) -> bool {
    m.floats()
}
fn panic_condition(m: &Mob) -> bool {
    mem_ref(m).is_some_and(|mm| mm.hurt_by.present() || mm.nearest_hostile.present())
}
/// `PositionTracker.isVisibleBy`.
fn tracker_visible(m: &mut Mob, w: &MobWorld, t: Tracker) -> bool {
    match t {
        Tracker::Entity(who, _) => {
            w.target_info(who).is_some_and(|i| i.alive) && visible_contains(m, w, who)
        }
        _ => true,
    }
}
/// `MoveToTargetSink.reachedTarget`.
pub(super) fn reached(m: &Mob, w: &MobWorld, walk: &WalkTarget) -> bool {
    walk.target
        .block(w)
        .is_some_and(|p| manhattan(p, block_of(m.position)) <= walk.close)
}
/// `MoveToTargetSink.tryComputePath`, for the brains on these memories
/// (villager, monster, warden): `cant_reach` is the brain's
/// `CANT_REACH_WALK_TARGET_SINCE`.
pub(super) fn compute_path(
    m: &mut Mob,
    w: &MobWorld,
    now: i64,
    walk: &WalkTarget,
    path: &mut Option<Path>,
    speed: &mut f32,
    cant_reach: fn(&mut Mob) -> &mut Slot<i64>,
) -> bool {
    let Some(target) = walk.target.block(w) else {
        return false;
    };
    *path = m.create_path_to(w, target, 0);
    *speed = walk.speed;
    if reached(m, w, walk) {
        cant_reach(m).clear();
    } else {
        let can_reach = path.as_ref().is_some_and(|p| p.reached);
        let since = cant_reach(m);
        if can_reach {
            since.clear();
        } else if !since.present() {
            since.set(now);
        }
        if path.is_some() {
            return true;
        }
        let to = [
            f64::from(target[0]) + 0.5,
            f64::from(target[1]),
            f64::from(target[2]) + 0.5,
        ];
        if let Some(step) =
            m.default_random_pos_towards(w, 10, 7, to, f64::from(std::f32::consts::FRAC_PI_2))
        {
            let p = [
                step[0].floor() as i32,
                step[1].floor() as i32,
                step[2].floor() as i32,
            ];
            *path = m.create_path_to(w, p, 0);
            return path.is_some();
        }
    }
    false
}
/// `LookAndFollowTradingPlayerSink.checkExtraStartConditions`.
fn follow_trading_condition(m: &Mob, w: &MobWorld) -> bool {
    m.extra.flag2
        && m.alive()
        && !m.fluids.in_water
        && m.hurt_time <= 0
        && w.selected_player()
            .is_some_and(|p| m.distance_sqr(p.position) <= 16.0)
}
fn follow_trading_player(m: &mut Mob) {
    let mm = mem(m);
    mm.walk_target.set(WalkTarget {
        target: Tracker::Entity(Who::Player, false),
        speed: 0.5,
        close: 2,
    });
    mm.look_target.set(Tracker::Entity(Who::Player, true));
}
/// `GiveGiftToHero.isHeroVisible`.
fn hero_visible(m: &Mob, w: &MobWorld) -> bool {
    mem_ref(m).is_some_and(|mm| mm.nearest_visible_player.get() == Some(&Who::Player))
        && w.selected_player().is_some_and(|p| p.hero)
}
/// `ShowTradesToPlayer.checkExtraStartConditions`.
fn show_trades_condition(m: &Mob, w: &MobWorld) -> bool {
    let Some(target) = mem_ref(m).and_then(|mm| mm.interaction_target.value()) else {
        return false;
    };
    target == Who::Player
        && m.alive()
        && !m.is_baby()
        && w.target_info(target)
            .is_some_and(|t| t.alive && m.distance_sqr(t.position) <= 17.0)
}
/// `BehaviorUtils.targetIsValid` for a villager.
fn villager_target_valid(m: &mut Mob, w: &MobWorld, which: Mem) -> bool {
    let target = mem_ref(m).and_then(|mm| match which {
        Mem::InteractionTarget => mm.interaction_target.value(),
        Mem::BreedTarget => mm.breed_target.value(),
        _ => None,
    });
    let Some(Who::Mob(id)) = target else {
        return false;
    };
    w.seen(id)
        .is_some_and(|s| s.species == Species::Villager && s.alive)
        && visible_contains(m, w, Who::Mob(id))
}
/// `Villager.playWorkSound`.
fn play_work_sound(m: &mut Mob, cx: &mut Bx) {
    let Some(index) = cx.w.professions.state_index(&m.extra.profession) else {
        return;
    };
    if index < 15 {
        if let Some(sound) = super::villager::work_sound(index as u8) {
            m.voice(sound, cx.events);
        }
    } else if let Some(sound) = cx.w.professions.entry(index).and_then(|p| p.sound.clone()) {
        let pitch = m.voice_pitch();
        if !m.silent {
            cx.events.push(MobEvent::ProfessionWorkSound(
                sound,
                [m.position.x, m.position.y, m.position.z],
                super::ai::sound_volume(m),
                pitch,
            ));
        }
    }
}

/// `VillagerMakeLove.isBreedingPossible`.
fn breeding_possible(m: &mut Mob, w: &MobWorld) -> bool {
    let Some(Who::Mob(id)) = mem_ref(m).and_then(|mm| mm.breed_target.value()) else {
        return false;
    };
    villager_target_valid(m, w, Mem::BreedTarget)
        && super::villager::can_breed_in(m, w)
        && w.seen(id).is_some_and(|s| s.in_love)
}
/// `VillagerMakeLove.takeVacantBed`: `PoiManager.take(HOME, ..., 48)` over a
/// sphere of 48 blocks, the nearest bed head no villager has claimed that the
/// villager can walk to (`canReach`: a path that gets there).
fn take_bed_for_child(m: &mut Mob, w: &MobWorld) -> Option<[i32; 3]> {
    let claimed: Vec<[i32; 3]> = w
        .others
        .iter()
        .filter(|s| s.species == Species::Villager && s.id != m.id)
        .filter_map(|s| s.bed)
        .chain(m.extra.bed)
        .collect();
    let from = block_of(m.position);
    let mut beds: Vec<[i32; 3]> = homes_in_range(m, w, 48)
        .into_iter()
        .filter(|p| {
            w.prop(p[0], p[1], p[2], "part") == Some("head")
                && w.prop(p[0], p[1], p[2], "occupied") != Some("true")
                && !claimed.contains(p)
        })
        .collect();
    // Nearest first; equally near beds stay in scan order.
    beds.sort_by_key(|p| dist_sqr(*p, from));
    beds.into_iter().find(|&p| {
        m.create_path_to(w, p, (Poi::Vanilla(PoiType::Home)).valid_range())
            .is_some_and(|path| path.reached)
    })
}
/// `BehaviorUtils.lockGazeAndWalkToEachOther`: this villager's half, and
/// the other villager's through a `LockGaze` event.
fn lock_gaze(m: &mut Mob, target: Who, cx: &mut Bx) {
    lock_gaze_half(m, target);
    if let Who::Mob(other) = target {
        cx.events.push(MobEvent::LockGaze {
            mob: other,
            partner: m.id,
        });
    }
}
/// One villager's half of `lockGazeAndWalkToEachOther`: look at the other
/// and walk to it.
pub fn lock_gaze_half(m: &mut Mob, target: Who) {
    if super::villager::ext(m).is_none_or(|e| e.brain.is_none()) {
        return;
    }
    let mm = mem(m);
    mm.look_target.set(Tracker::Entity(target, true));
    mm.walk_target.set(WalkTarget {
        target: Tracker::Entity(target, true),
        speed: 0.5,
        close: 2,
    });
}
/// `SetWalkTargetFromBlockMemory`.
fn walk_to_block_memory(
    m: &mut Mob,
    cx: &mut Bx,
    which: PoiMem,
    speed: f32,
    close: i32,
    too_far: i32,
    too_long: i64,
) -> bool {
    if mem(m).walk_target.present() {
        return false;
    }
    let Some(target) = which.get(m) else {
        return false;
    };
    let since = mem(m).cant_reach_walk_target_since.value();
    let here = block_of(m.position);
    if since.is_none_or(|s| cx.w.game_time - s <= too_long) {
        if manhattan(target, here) > too_far {
            let to = [
                f64::from(target[0]) + 0.5,
                f64::from(target[1]),
                f64::from(target[2]) + 0.5,
            ];
            let mut tries = 0;
            loop {
                let step = m.default_random_pos_towards(
                    cx.w,
                    15,
                    7,
                    to,
                    f64::from(std::f32::consts::FRAC_PI_2),
                );
                if let Some(s) = step {
                    let b = [
                        s[0].floor() as i32,
                        s[1].floor() as i32,
                        s[2].floor() as i32,
                    ];
                    if manhattan(b, block_of(m.position)) <= too_far {
                        mem(m).walk_target.set(WalkTarget::point(s, speed, close));
                        break;
                    }
                }
                tries += 1;
                if tries == 1000 {
                    which.clear(m);
                    mem(m).cant_reach_walk_target_since.set(cx.now);
                    return true;
                }
            }
        } else if manhattan(target, here) > close {
            mem(m)
                .walk_target
                .set(WalkTarget::block(target, speed, close));
        }
    } else {
        which.clear(m);
        mem(m).cant_reach_walk_target_since.set(cx.now);
    }
    true
}
/// `InteractWithDoor`: open the doors on the path, close the ones passed.
fn interact_with_doors(m: &mut Mob, cx: &mut Bx, from: PathNode, to: PathNode) {
    let (from, to) = ([from.x, from.y, from.z], [to.x, to.y, to.z]);
    // The door being left is remembered even when it is open already; the
    // one ahead only when this villager opens it.
    for (p, always) in [(from, true), (to, false)] {
        let Some(open) = door_open(cx.w, p) else {
            continue;
        };
        if !open {
            cx.events.push(MobEvent::SetDoorOpen { pos: p, open: true });
        }
        if always || !open {
            remember_door(m, p);
        }
    }
    close_doors(m, cx, Some(from), Some(to));
}
/// Whether the block at `p` is a door mobs open (`MOB_INTERACTABLE_DOORS`), and
/// then whether it is open.
fn door_open(w: &MobWorld, p: [i32; 3]) -> Option<bool> {
    super::brain::door_open(w, p)
}
fn remember_door(m: &mut Mob, p: [i32; 3]) {
    let doors = &mut mem(m).doors_to_close;
    match doors.get_mut() {
        Some(list) if list.contains(&p) => {}
        Some(list) => list.push(p),
        None => doors.set(vec![p]),
    }
}
/// `InteractWithDoor.closeDoorsThatIHaveOpenedOrPassedThrough`: the remembered
/// doors other than the two of the step being taken are forgotten, and closed
/// when still open, near (3 blocks) and no other villager within 2 blocks of
/// one is passing through it.
fn close_doors(m: &mut Mob, cx: &mut Bx, from: Option<[i32; 3]>, to: Option<[i32; 3]>) {
    let Some(doors) = mem(m).doors_to_close.get().cloned() else {
        return;
    };
    let near = mem(m).mobs.value().unwrap_or_default();
    let mut kept = Vec::new();
    for door in doors {
        if from == Some(door) || to == Some(door) {
            kept.push(door);
            continue;
        }
        if !closer_to_center(door, m.position, 3.0) || door_open(cx.w, door) != Some(true) {
            continue;
        }
        let passing = near.iter().any(|&who| {
            let Who::Mob(id) = who else { return false };
            cx.w.seen(id).is_some_and(|s| {
                s.species == Species::Villager
                    && closer_to_center(door, s.position, 2.0)
                    && s.villager
                        .as_ref()
                        .and_then(|v| v.path_nodes)
                        .is_some_and(|(prev, next)| prev.is_some_and(|p| p == door || next == door))
            })
        });
        if !passing {
            cx.events.push(MobEvent::SetDoorOpen {
                pos: door,
                open: false,
            });
        }
    }
    mem(m).doors_to_close.set(kept);
}

/// Entity event 14: the client shows happy particles (with its own random,
/// not the mob's).
/// Entity event 14 (`AcquirePoi`, `AssignProfessionFromJobSite`):
/// `AbstractVillager.addParticlesAroundSelf(HAPPY_VILLAGER)` on the client.
fn happy_particles(m: &Mob, cx: &mut Bx) {
    cx.events.push(MobEvent::AroundSelf {
        mob: m.id,
        event: 14,
        kind: "happy_villager",
        feet: [m.position.x, m.position.y, m.position.z],
        width: f64::from(m.width()),
        height: f64::from(m.height()),
        burst: crate::particles::Burst::VILLAGER,
    });
}
