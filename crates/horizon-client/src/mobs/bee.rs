//! Bees (`Bee`): flying about (`FlyingMoveControl`, `BeeWanderGoal`), finding
//! flowers and hovering over them until they carry nectar
//! (`BeePollinateGoal`), `NeutralMob` anger at whoever hurts them, stinging
//! once and dying of it, and the hive and flower bookkeeping: finding a hive
//! with room nearby (`BeeLocateHiveGoal`), flying home at night, in the rain
//! or with nectar (`BeeGoToHiveGoal`) and going in (`BeeEnterHiveGoal`, done
//! by the host: [`MobEvent::EnterHive`]); the hive lets them out
//! (`crate::beehive`).
use super::{
    Damage, DamageKind, Mob, MobEvent, MobWorld, Species, Who,
    control::{LookKind, MoveKind},
    goals::{
        Breed, Cx, Float, FollowParent, Goal, HurtByTarget, MOVE, MeleeAttack, NearestTarget,
        Tempt, goal_clone, reduced,
    },
    nav::NavKind,
    path::PathType,
};
use crate::beehive::BeehiveExt;
use horizon_core::random::{LevelRandom, RandomSource};
use std::collections::HashMap;

const FLAG_ROLL: u8 = 2;
const FLAG_HAS_STUNG: u8 = 4;
const FLAG_HAS_NECTAR: u8 = 8;

/// The bee's own fields (`Bee`'s instance state and its synced flags).
#[derive(Clone, Debug)]
pub struct Bee {
    /// `DATA_FLAGS_ID`: rolling, has stung, has nectar.
    pub flags: u8,
    /// `DATA_ANGER_END_TIME`, -1 when calm.
    pub anger_end: i64,
    /// A legacy `AngerTime` read from a save: ticks of anger left, not yet
    /// turned into the absolute `anger_end`
    /// (`NeutralMob.setTimeToRemainAngry` adds it to the level's game time).
    /// `from_nbt` has no clock, so `finish_load` (and the first tick)
    /// settles it once a game time is known.
    pub anger_time: Option<i64>,
    /// `persistentAngerTarget`.
    pub angry_at: Option<Who>,
    /// The `angry_at` UUID read from a save naming a mob the level has not
    /// resolved yet (`EntityReference`): `angry_at` is `Who::Mob(0)` while
    /// this is set, and the UUID is what a save writes back until the mob
    /// enters the level.
    pub angry_at_ref: Option<[i32; 4]>,
    pub roll: f32,
    pub roll_o: f32,
    pub time_since_sting: i32,
    pub ticks_without_nectar: i32,
    pub stay_out_of_hive: i32,
    pub crops_grown: i32,
    /// `remainingCooldownBeforeLocatingNewHive` and `...NewFlower`.
    pub hive_cooldown: i32,
    pub flower_cooldown: i32,
    pub flower: Option<[i32; 3]>,
    pub hive: Option<[i32; 3]>,
    pub under_water: i32,
    /// `BeePollinateGoal.pollinating`, read by the navigation and look control.
    pub pollinating: bool,
    /// The cooldowns `ValidateHiveGoal` and `ValidateFlowerGoal` draw when built.
    pub validate_hive_cooldown: i32,
    pub validate_flower_cooldown: i32,
    /// `BeeGoToHiveGoal.blacklistedTargets`: the last three hives it gave up on.
    pub hive_blacklist: Vec<[i32; 3]>,
    /// What `sting` took from the bee before the victim's `hurtServer` answer
    /// was known, put back by `sting_refused`.
    undo: Option<StungUndo>,
}
/// `Bee.doHurtTarget`'s sting, kept until the game says whether the victim's
/// `hurtServer` reported a hurt.
#[derive(Clone, Debug)]
struct StungUndo {
    flags: u8,
    anger_end: i64,
    angry_at: Option<Who>,
    angry_at_ref: Option<[i32; 4]>,
    last_hurt_by: Option<Who>,
    last_hurt_by_ref: Option<[i32; 4]>,
    last_hurt_by_time: i32,
    target: Option<Who>,
}
impl Default for Bee {
    fn default() -> Self {
        Self {
            flags: 0,
            anger_end: -1,
            anger_time: None,
            angry_at: None,
            angry_at_ref: None,
            roll: 0.0,
            roll_o: 0.0,
            time_since_sting: 0,
            ticks_without_nectar: 0,
            stay_out_of_hive: 0,
            crops_grown: 0,
            hive_cooldown: 0,
            flower_cooldown: 0,
            flower: None,
            hive: None,
            under_water: 0,
            pollinating: false,
            validate_hive_cooldown: 0,
            validate_flower_cooldown: 0,
            hive_blacklist: Vec::new(),
            undo: None,
        }
    }
}

fn st(m: &mut Mob) -> &mut Bee {
    m.extra.bee.get_or_insert_with(Default::default)
}
pub fn get(m: &Mob) -> Option<&Bee> {
    m.extra.bee.as_deref()
}
/// The `angry_at` UUID a loaded bee has not resolved to a mob yet, if any.
pub fn angry_at_ref(m: &Mob) -> Option<[i32; 4]> {
    get(m).and_then(|b| b.angry_at_ref)
}
/// `NeutralMob.readPersistentAngerSaveData`'s resolution for a bee: the
/// saved UUID names `who` in the level now.
pub fn set_angry_at_resolved(m: &mut Mob, who: Who) {
    let b = st(m);
    b.angry_at = Some(who);
    b.angry_at_ref = None;
}
fn flag(m: &Mob, f: u8) -> bool {
    get(m).is_some_and(|b| b.flags & f != 0)
}
fn set_flag(m: &mut Mob, f: u8, value: bool) {
    let b = st(m);
    if value {
        b.flags |= f;
    } else {
        b.flags &= !f;
    }
}
pub fn has_nectar(m: &Mob) -> bool {
    flag(m, FLAG_HAS_NECTAR)
}
pub fn has_stung(m: &Mob) -> bool {
    flag(m, FLAG_HAS_STUNG)
}
pub fn rolling(m: &Mob) -> bool {
    flag(m, FLAG_ROLL)
}
/// A client's bee from the server's `DATA_FLAGS_ID` and `DATA_ANGER_END_TIME`
/// (the texture and the roll read them).
pub fn set_synced(m: &mut Mob, flags: Option<u8>, anger_end: Option<i64>) {
    let b = st(m);
    if let Some(flags) = flags {
        b.flags = flags;
    }
    if let Some(anger_end) = anger_end {
        b.anger_end = anger_end;
        b.anger_time = None;
    }
}
/// `Bee.setHasNectar`: nectar resets the time without it.
pub fn set_has_nectar(m: &mut Mob, value: bool) {
    if value {
        st(m).ticks_without_nectar = 0;
    }
    set_flag(m, FLAG_HAS_NECTAR, value);
}
pub fn set_has_stung(m: &mut Mob, value: bool) {
    set_flag(m, FLAG_HAS_STUNG, value);
}
pub fn pollinating(m: &Mob) -> bool {
    m.species() == Species::Bee && get(m).is_some_and(|b| b.pollinating)
}
/// `BeeLookControl.resetXRotOnTick`: the pitch stays put while pollinating.
fn set_pollinating(m: &mut Mob, value: bool) {
    st(m).pollinating = value;
    m.ai.look.kind = if value {
        LookKind::Fixed
    } else {
        LookKind::Default
    };
}
/// `Mth.nextInt(random, min, max)`.
fn next_int(m: &mut Mob, min: i32, max: i32) -> i32 {
    m.random.next_int_between_inclusive(min, max).unwrap_or(min)
}

/// `Bee(EntityType, Level)` with `registerGoals` and `createNavigation`.
pub fn register(m: &mut Mob) {
    m.ai.mov.kind = MoveKind::Flying {
        max_turn: 20.0,
        hovers: true,
    };
    m.ai.nav.kind = NavKind::Flying;
    m.ai.nav.can_open_doors = false;
    m.set_required_path_length(48.0);
    m.set_malus(PathType::Fire, -1.0);
    m.set_malus(PathType::Water, -1.0);
    m.set_malus(PathType::WaterBorder, 16.0);
    m.set_malus(PathType::Cocoa, -1.0);
    m.set_malus(PathType::Fence, -1.0);
    let tempt = m.kind.tempt.clone();
    let g = &mut m.ai.goals;
    g.add(0, BeeAttack(MeleeAttack::new(f64::from(1.4_f32), true)));
    g.add(1, EnterHive);
    g.add(2, Breed::new(1.0));
    g.add(3, Tempt::new(1.25, tempt, false));
    g.add(3, ValidateHive { last: -1 });
    g.add(3, ValidateFlower { last: -1 });
    g.add(4, Pollinate::default());
    g.add(5, FollowParent::new(1.25));
    g.add(5, LocateHive);
    g.add(5, GoToHive::default());
    g.add(6, GoToKnownFlower::default());
    g.add(7, GrowCrop);
    g.add(8, Wander);
    g.add(9, Float);
    // FloatGoal's constructor lets the navigation float.
    m.ai.nav.can_float = true;
    let t = &mut m.ai.targets;
    t.add(1, HurtByTarget::new().alert().bee());
    t.add(2, BecomeAngryTarget::new());
    // ResetUniversalAngerTargetGoal only runs with the universalAnger rule.
    m.extra.bee = Some(Box::default());
    draw_cooldowns(m);
}
/// The random draws of the constructor: the validate goals' cooldowns (built
/// in `registerGoals`), then the field initialiser of the flower cooldown.
/// The parity probe draws them again once the random is seeded.
pub fn draw_cooldowns(m: &mut Mob) {
    let hive = next_int(m, 20, 40);
    let flower = next_int(m, 20, 40);
    let locate = next_int(m, 20, 60);
    let b = st(m);
    b.validate_hive_cooldown = hive;
    b.validate_flower_cooldown = flower;
    b.flower_cooldown = locate;
}

// --- NeutralMob -------------------------------------------------------------

/// `NeutralMob.isAngry`.
pub fn angry(m: &Mob, w: &MobWorld) -> bool {
    get(m).is_some_and(|b| b.anger_end > 0 && b.anger_end - w.game_time > 0)
}
/// `NeutralMob.stopBeingAngry`.
pub fn stop_being_angry(m: &mut Mob) {
    stop_being_angry_with_world(m, None);
}

fn stop_being_angry_with_world(m: &mut Mob, world: Option<&MobWorld>) {
    m.ai.last_hurt_by = None;
    m.ai.last_hurt_by_ref = None;
    m.ai.last_hurt_by_time = m.age as i32;
    if let Some(world) = world {
        m.set_ai_target(world, None);
    } else {
        m.ai.target = None;
    }
    let b = st(m);
    b.angry_at = None;
    b.angry_at_ref = None;
    b.anger_end = -1;
    b.anger_time = None;
}
/// `NeutralMob.playerDied`: the anger at the player who died ends.
pub fn forgive_dead_player(m: &mut Mob) {
    if get(m).and_then(|b| b.angry_at) == Some(Who::Player) {
        stop_being_angry(m);
    }
}
/// `Bee.startPersistentAngerTimer`: 20 to 39 seconds.
fn start_anger_timer(m: &mut Mob, w: &MobWorld) {
    let ticks = next_int(m, 400, 780);
    let b = st(m);
    b.anger_end = w.game_time + i64::from(ticks);
    b.anger_time = None;
}
/// `NeutralMob.isValidPlayerTarget`: not creative or spectator, and not on
/// Peaceful.
fn valid_player_target(w: &MobWorld) -> bool {
    w.difficulty.id != 0
        && w.selected_player()
            .is_some_and(|p| !p.creative && !p.spectator)
}
/// `NeutralMob.updatePersistentAnger(level, false)`.
fn update_persistent_anger(m: &mut Mob, w: &MobWorld) {
    let previous = m.ai.target;
    let angry_at = get(m).and_then(|b| b.angry_at);
    let dead_mob = |who: Who| match who {
        Who::Mob(id) => w.seen(id).is_none_or(|s| !s.alive),
        Who::Player => false,
    };
    if let Some(p) = previous
        && dead_mob(p)
        && angry_at == Some(p)
    {
        stop_being_angry_with_world(m, Some(w));
        return;
    }
    if let Some(target) = m.ai.target
        && angry_at != Some(target)
    {
        let b = st(m);
        b.angry_at = Some(target);
        b.angry_at_ref = None;
        start_anger_timer(m, w);
    }
    if angry_at.is_some() && !angry(m, w) {
        stop_being_angry_with_world(m, Some(w));
    }
    if angry_at == Some(Who::Player) && !valid_player_target(w) {
        stop_being_angry_with_world(m, Some(w));
    }
}
/// `beeCanTarget`: angry and still armed.
fn can_target(m: &Mob, w: &MobWorld) -> bool {
    angry(m, w) && !has_stung(m)
}

// --- the bee's ticks ----------------------------------------------------------

/// `Bee.tick` after `super.tick()`: nectar drips (positions drawn from the
/// level's random even on the server), then the roll.
pub fn tick(m: &mut Mob, level_random: &mut LevelRandom) {
    if has_nectar(m) && get(m).is_some_and(|b| b.crops_grown < 10) && m.random.next_float() < 0.05 {
        let mut i = 0;
        while i < m.random.next_int_bound(2).unwrap_or(0) + 1 {
            let _ = (level_random.next_double(), level_random.next_double());
            i += 1;
        }
    }
    let roll = rolling(m);
    let b = st(m);
    b.roll_o = b.roll;
    b.roll = if roll {
        (b.roll + 0.2).min(1.0)
    } else {
        (b.roll - 0.24).max(0.0)
    };
}
/// `Bee.aiStep` after `super.aiStep()`.
pub fn ai_step(m: &mut Mob, w: &MobWorld) {
    // A legacy `AngerTime` no load path settled yet anchors at this tick.
    finish_load(m, w.game_time);
    let b = st(m);
    for c in [
        &mut b.stay_out_of_hive,
        &mut b.hive_cooldown,
        &mut b.flower_cooldown,
    ] {
        if *c > 0 {
            *c -= 1;
        }
    }
    let close = m
        .target_info(w)
        .is_some_and(|t| m.distance_sqr(t.position) < 4.0);
    let roll = angry(m, w) && !has_stung(m) && close;
    set_flag(m, FLAG_ROLL, roll);
    if m.age.is_multiple_of(20) && !hive_valid(m, w) {
        st(m).hive = None;
    }
}
/// `Bee.customServerAiStep`: drowning, the sting's slow death, the time
/// without nectar and the anger.
pub fn server_ai_step(m: &mut Mob, cx: &mut Cx) {
    finish_load(m, cx.w.game_time);
    let stung = has_stung(m);
    let in_water = m.fluids.in_water;
    let b = st(m);
    b.under_water = if in_water { b.under_water + 1 } else { 0 };
    if b.under_water > 20 {
        m.damage(cx.level, 1.0, Damage::of(DamageKind::Drown));
    }
    if stung {
        let b = st(m);
        b.time_since_sting += 1;
        let t = b.time_since_sting;
        if t % 5 == 0
            && m.random
                .next_int_bound((1200 - t).clamp(1, 1200))
                .unwrap_or(1)
                == 0
        {
            let health = m.health;
            m.damage(cx.level, health, Damage::of(DamageKind::Generic));
        }
    }
    if !has_nectar(m) {
        // Vanilla `int` increments wrap; a save can load `i32::MAX` here
        // (`TicksSincePollination` now reads any numeric tag).
        let ticks = &mut st(m).ticks_without_nectar;
        *ticks = ticks.wrapping_add(1);
    }
    update_persistent_anger(m, cx.w);
}
/// `Bee.hurtServer`: a hit ends pollinating.
pub fn hurt(m: &mut Mob) {
    set_pollinating(m, false);
}
/// `Bee.doHurtTarget`: a sting for the attack damage, poison on normal (10 s)
/// and hard (18 s), then the bee has stung and calms down. The game applies
/// the stinger and the poison, and the sound, only when the hit lands
/// (`MobEvent::Sting`); a refused hit puts the stinger and the anger back.
pub fn sting(m: &mut Mob, who: Who, cx: &mut Cx) {
    let from = [m.position.x, m.position.y, m.position.z];
    let amount = (m.attrs.attack_damage as i32) as f32;
    // `Bee.doHurtTarget`: any living target is poisoned when the hit lands,
    // 10 s on normal and 18 s on hard. Easy adds none.
    let seconds = match cx.w.difficulty.id {
        2 => 10,
        3 => 18,
        _ => 0,
    };
    let source = Damage {
        kind: DamageKind::Sting,
        attacker: Some(Who::Mob(m.id)),
        from: Some(from),
        attacker_species: Some(Species::Bee),
        direct: true,
        direct_on_fire: false,
    };
    cx.events.push(cx.w.route_player_event(MobEvent::Sting {
        target: who,
        amount,
        poison_ticks: seconds * 20,
        source,
    }));
    // `setHasStung(true)` and `stopBeingAngry`, which vanilla runs inside the
    // bee's tick: `Bee.tick`'s roll and the goals after the sting read them
    // before the game can hear whether the victim took the hit.
    let undo = StungUndo {
        flags: get(m).map_or(0, |b| b.flags),
        anger_end: get(m).map_or(-1, |b| b.anger_end),
        angry_at: get(m).and_then(|b| b.angry_at),
        angry_at_ref: get(m).and_then(|b| b.angry_at_ref),
        last_hurt_by: m.ai.last_hurt_by,
        last_hurt_by_ref: m.ai.last_hurt_by_ref,
        last_hurt_by_time: m.ai.last_hurt_by_time,
        target: m.ai.target,
    };
    set_has_stung(m, true);
    stop_being_angry_with_world(m, Some(cx.w));
    st(m).undo = Some(undo);
}
/// `Bee.doHurtTarget`'s sting landed: the stinger and the calm-down stay.
/// Returns whether its sting is heard: `Entity.playSound` skips a silent
/// entity.
pub fn sting_landed(m: &mut Mob) -> bool {
    st(m).undo = None;
    !m.silent
}
/// `Bee.doHurtTarget`'s sting was refused (`hurtServer` reported no hurt): the
/// bee keeps the stinger and the anger `sting` took from it.
pub fn sting_refused(m: &mut Mob) {
    let Some(undo) = st(m).undo.take() else {
        return;
    };
    m.ai.last_hurt_by = undo.last_hurt_by;
    m.ai.last_hurt_by_ref = undo.last_hurt_by_ref;
    m.ai.last_hurt_by_time = undo.last_hurt_by_time;
    m.ai.target = undo.target;
    let b = st(m);
    b.flags = undo.flags;
    b.anger_end = undo.anger_end;
    b.angry_at = undo.angry_at;
    b.angry_at_ref = undo.angry_at_ref;
}

// --- places -------------------------------------------------------------------

fn block_pos(m: &Mob) -> [i32; 3] {
    [
        m.position.x.floor() as i32,
        m.position.y.floor() as i32,
        m.position.z.floor() as i32,
    ]
}
/// `Bee.closerThan`: `Vec3i.closerThan` from the bee's block.
fn closer_than(m: &Mob, p: [i32; 3], dist: i32) -> bool {
    let b = block_pos(m);
    let d = |i: usize| f64::from(p[i] - b[i]);
    d(0) * d(0) + d(1) * d(1) + d(2) * d(2) < f64::from(dist * dist)
}
fn too_far(m: &Mob, p: [i32; 3]) -> bool {
    !closer_than(m, p, 48)
}
/// `Bee.getBeehiveBlockEntity`: the hive's block entity, unless too far.
fn hive_entity<'a>(m: &Mob, w: &'a MobWorld) -> Option<&'a crate::beehive::Beehive> {
    let h = get(m)?.hive?;
    if too_far(m, h) {
        return None;
    }
    match w.world.block_entities.get(&(h[0], h[1], h[2])) {
        Some(crate::containers::BlockEntity::Beehive(hive)) => Some(hive),
        _ => None,
    }
}
fn hive_valid(m: &Mob, w: &MobWorld) -> bool {
    hive_entity(m, w).is_some()
}
/// `BeehiveBlockEntity.isFireNearby`: fire (not soul fire) next to the hive.
fn hive_near_fire(m: &Mob, w: &MobWorld) -> bool {
    let Some(h) = get(m).and_then(|b| b.hive).filter(|_| hive_valid(m, w)) else {
        return false;
    };
    (-1..=1).any(|dx| {
        (-1..=1).any(|dy| {
            (-1..=1).any(|dz| w.block_name(h[0] + dx, h[1] + dy, h[2] + dz) == "minecraft:fire")
        })
    })
}
/// `EnvironmentAttributes.BEES_STAY_IN_HIVE`: the overworld's night, or rain.
pub fn bees_stay_in_hive(w: &MobWorld) -> bool {
    bees_stay_in(w.dimension_type, w.day_time, w.raining)
}
/// [`bees_stay_in_hive`] from the three things it reads, for a hive's tick,
/// which has no [`MobWorld`] to build: the level's dimension type, its day
/// time and whether it rains there (a level with weather, rain level over 0.2).
pub fn bees_stay_in(
    dimension_type: &horizon_world::dimension_type::DimensionFacts,
    day_time: i64,
    raining: bool,
) -> bool {
    let night = dimension_type.has_timeline("minecraft:day")
        && (12542..23460).contains(&day_time.rem_euclid(24000));
    night || raining
}
fn tired_of_looking_for_nectar(m: &Mob) -> bool {
    get(m).is_some_and(|b| b.ticks_without_nectar > 3600)
}
/// `Bee.wantsToEnterHive`.
fn wants_to_enter_hive(m: &Mob, w: &MobWorld) -> bool {
    let Some(b) = get(m) else { return false };
    if b.stay_out_of_hive > 0 || b.pollinating || has_stung(m) || m.ai.target.is_some() {
        return false;
    }
    (has_nectar(m) || tired_of_looking_for_nectar(m) || bees_stay_in_hive(w))
        && !hive_near_fire(m, w)
}
/// `Bee.setHivePos`.
pub fn set_hive(m: &mut Mob, hive: Option<[i32; 3]>) {
    st(m).hive = hive;
}
/// `Bee.setSavedFlowerPos`.
pub fn set_flower(m: &mut Mob, flower: Option<[i32; 3]>) {
    st(m).flower = flower;
}
/// `Bee.dropOffNectar`.
pub fn drop_off_nectar(m: &mut Mob) {
    set_has_nectar(m, false);
    st(m).crops_grown = 0;
}
/// `Bee.setStayOutOfHiveCountdown`: the bee will not enter a hive for 400
/// ticks (the hive passes that when a sedated hive lets its bees out).
pub fn set_stay_out_of_hive_countdown(m: &mut Mob) {
    st(m).stay_out_of_hive = 400;
}
fn drop_hive(m: &mut Mob) {
    let b = st(m);
    b.hive = None;
    b.hive_cooldown = 200;
}
fn drop_flower(m: &mut Mob) {
    st(m).flower = None;
    let cooldown = next_int(m, 20, 60);
    st(m).flower_cooldown = cooldown;
}
/// `Bee.attractsBees`.
pub fn attracts_bees(w: &MobWorld, p: [i32; 3]) -> bool {
    let name = w.block_name(p[0], p[1], p[2]);
    if !w.has_tag("minecraft:bee_attractive", name) {
        return false;
    }
    if w.prop(p[0], p[1], p[2], "waterlogged") == Some("true") {
        return false;
    }
    name != "minecraft:sunflower" || w.prop(p[0], p[1], p[2], "half") == Some("upper")
}
/// `BlockPos.withinBoxByManhattanDistance`: nearest first by Manhattan
/// distance, then x, y, and +z before -z.
fn manhattan_box(o: [i32; 3], rx: i32, ry: i32, rz: i32) -> Vec<[i32; 3]> {
    let mut out = Vec::new();
    for depth in 0..=rx + ry + rz {
        let max_x = rx.min(depth);
        for x in -max_x..=max_x {
            let max_y = ry.min(depth - x.abs());
            for y in -max_y..=max_y {
                let z = depth - x.abs() - y.abs();
                if z <= rz {
                    out.push([o[0] + x, o[1] + y, o[2] + z]);
                    if z != 0 {
                        out.push([o[0] + x, o[1] + y, o[2] - z]);
                    }
                }
            }
        }
    }
    out
}
/// `Bee.pathfindRandomlyTowards`.
fn pathfind_randomly_towards(m: &mut Mob, w: &MobWorld, p: [i32; 3]) {
    let target = [
        f64::from(p[0]) + 0.5,
        f64::from(p[1]),
        f64::from(p[2]) + 0.5,
    ];
    let here = block_pos(m);
    let y_delta = target[1] as i32 - here[1];
    let y_adjust = if y_delta > 2 {
        4
    } else if y_delta < -2 {
        -4
    } else {
        0
    };
    let dist = (p[0] - here[0]).abs() + (p[1] - here[1]).abs() + (p[2] - here[2]).abs();
    let (h, v) = if dist < 15 {
        (dist / 2, dist / 2)
    } else {
        (6, 8)
    };
    let max_rad = f64::from((std::f64::consts::PI / 10.0) as f32);
    if let Some(at) = m.air_random_pos_towards(w, h, v, y_adjust, target, max_rad) {
        m.ai.nav.max_visited_multiplier = 0.5;
        m.nav_move_to(w, at, 1.0);
    }
}

// --- goals ----------------------------------------------------------------------

/// `BaseBeeGoal`: none of these run while the bee is angry.
fn calm(m: &Mob, w: &MobWorld) -> bool {
    !angry(m, w)
}

/// `BeeAttackGoal`: a melee attack while angry and armed.
#[derive(Clone, Debug)]
struct BeeAttack(MeleeAttack);
impl Goal for BeeAttack {
    goal_clone!();
    fn name(&self) -> &'static str {
        "BeeAttackGoal"
    }
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx) && can_target(m, cx.w)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx) && can_target(m, cx.w)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx);
    }
}

/// `BeeBecomeAngryTargetGoal`: the player it is angry at, while armed.
#[derive(Clone, Debug)]
struct BecomeAngryTarget(NearestTarget);
impl BecomeAngryTarget {
    fn new() -> Self {
        Self(
            NearestTarget::player(true)
                .interval(10)
                .gate(can_target)
                // NeutralMob.isAngryAt: the persistent anger target, or
                // every player under the `universal_anger` rule.
                .when(|m, w| {
                    get(m).is_some_and(|b| {
                        b.angry_at == Some(Who::Player)
                            || (w.universal_anger && b.angry_at.is_none() && angry(m, w))
                    })
                }),
        )
    }
}
impl Goal for BecomeAngryTarget {
    goal_clone!();
    fn name(&self) -> &'static str {
        "BeeBecomeAngryTargetGoal"
    }
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        can_target(m, cx.w) && m.ai.target.is_some() && self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
}

/// `BeeEnterHiveGoal`: into the hive beside it, or forget it when full.
#[derive(Clone, Debug)]
struct EnterHive;
impl Goal for EnterHive {
    goal_clone!();
    fn name(&self) -> &'static str {
        "BeeEnterHiveGoal"
    }
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let close = get(m).and_then(|b| b.hive).is_some_and(|h| {
            let d = |i: usize, v: f64| f64::from(h[i]) + 0.5 - v;
            let (x, y, z) = (d(0, m.position.x), d(1, m.position.y), d(2, m.position.z));
            x * x + y * y + z * z < 4.0
        });
        let mut enter = false;
        if close && wants_to_enter_hive(m, cx.w) {
            match hive_entity(m, cx.w).map(|h| h.full()) {
                Some(false) => enter = true,
                Some(true) => st(m).hive = None,
                None => {}
            }
        }
        enter && calm(m, cx.w)
    }
    fn can_continue(&mut self, _m: &mut Mob, _cx: &mut Cx) -> bool {
        false
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(hive) = get(m).and_then(|b| b.hive).filter(|_| hive_valid(m, cx.w)) {
            cx.events.push(MobEvent::EnterHive { mob: m.id, hive });
        }
    }
}

/// `ValidateHiveGoal`: now and then, forget a hive that is gone.
#[derive(Clone, Debug)]
struct ValidateHive {
    last: i64,
}
impl Goal for ValidateHive {
    goal_clone!();
    fn name(&self) -> &'static str {
        "ValidateHiveGoal"
    }
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let cooldown = get(m).map_or(0, |b| b.validate_hive_cooldown);
        cx.w.game_time > self.last + i64::from(cooldown) && calm(m, cx.w)
    }
    fn can_continue(&mut self, _m: &mut Mob, _cx: &mut Cx) -> bool {
        false
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(h) = get(m).and_then(|b| b.hive)
            && cx.w.world.loaded(h[0], h[2])
            && !hive_valid(m, cx.w)
        {
            drop_hive(m);
        }
        self.last = cx.w.game_time;
    }
}

/// `ValidateFlowerGoal`: now and then, forget a flower that is gone.
#[derive(Clone, Debug)]
struct ValidateFlower {
    last: i64,
}
impl Goal for ValidateFlower {
    goal_clone!();
    fn name(&self) -> &'static str {
        "ValidateFlowerGoal"
    }
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let cooldown = get(m).map_or(0, |b| b.validate_flower_cooldown);
        cx.w.game_time > self.last + i64::from(cooldown) && calm(m, cx.w)
    }
    fn can_continue(&mut self, _m: &mut Mob, _cx: &mut Cx) -> bool {
        false
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(f) = get(m).and_then(|b| b.flower)
            && cx.w.world.loaded(f[0], f[2])
            && !attracts_bees(cx.w, f)
        {
            drop_flower(m);
        }
        self.last = cx.w.game_time;
    }
}

/// `BeePollinateGoal`: fly to a flower within five blocks and hover about
/// over it; after 400 ticks there the bee carries nectar.
#[derive(Clone, Debug, Default)]
struct Pollinate {
    successful: i32,
    last_sound: i32,
    hover: Option<[f64; 3]>,
    ticks: i32,
    /// `unreachableFlowerCache`: flowers and the game time until which they
    /// count as out of reach.
    unreachable: HashMap<[i32; 3], i64>,
}
impl Pollinate {
    fn long_enough(&self) -> bool {
        self.successful > 400
    }
    /// `findNearbyFlower`: the first reachable flower, nearest first.
    fn find_flower(&mut self, m: &mut Mob, w: &MobWorld) -> Option<[i32; 3]> {
        let mut cache = HashMap::new();
        let mut found = None;
        for p in manhattan_box(block_pos(m), 5, 5, 5) {
            if !attracts_bees(w, p) {
                continue;
            }
            let until = self.unreachable.get(&p).copied().unwrap_or(i64::MIN);
            if w.game_time < until {
                cache.insert(p, until);
                continue;
            }
            if m.create_path_to(w, p, 1).is_some_and(|path| path.reached) {
                found = Some(p);
                break;
            }
            cache.insert(p, w.game_time + 600);
        }
        self.unreachable = cache;
        found
    }
    fn set_wanted(&self, m: &mut Mob) {
        if let Some(h) = self.hover {
            m.ai.mov.set_wanted(h[0], h[1], h[2], f64::from(0.35_f32));
        }
    }
    fn offset(m: &mut Mob) -> f64 {
        f64::from((m.random.next_float() * 2.0 - 1.0) * 0.333_333_34)
    }
}
impl Goal for Pollinate {
    goal_clone!();
    fn name(&self) -> &'static str {
        "BeePollinateGoal"
    }
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let usable =
            if get(m).is_some_and(|b| b.flower_cooldown > 0) || has_nectar(m) || cx.w.raining {
                false
            } else if let Some(p) = self.find_flower(m, cx.w) {
                st(m).flower = Some(p);
                let at = [
                    f64::from(p[0]) + 0.5,
                    f64::from(p[1]) + 0.5,
                    f64::from(p[2]) + 0.5,
                ];
                m.nav_move_to(cx.w, at, f64::from(1.2_f32));
                true
            } else {
                let cooldown = next_int(m, 20, 60);
                st(m).flower_cooldown = cooldown;
                false
            };
        usable && calm(m, cx.w)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let go = if !pollinating(m) || get(m).is_none_or(|b| b.flower.is_none()) || cx.w.raining {
            false
        } else if self.long_enough() {
            m.random.next_float() < 0.2
        } else {
            true
        };
        go && calm(m, cx.w)
    }
    fn start(&mut self, m: &mut Mob, _cx: &mut Cx) {
        self.successful = 0;
        self.ticks = 0;
        self.last_sound = 0;
        set_pollinating(m, true);
        st(m).ticks_without_nectar = 0;
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        if self.long_enough() {
            set_has_nectar(m, true);
        }
        set_pollinating(m, false);
        m.nav_stop();
        st(m).flower_cooldown = 200;
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, _cx: &mut Cx) {
        let Some(f) = get(m).and_then(|b| b.flower) else {
            return;
        };
        self.ticks += 1;
        if self.ticks > 600 {
            drop_flower(m);
            set_pollinating(m, false);
            st(m).flower_cooldown = 200;
            return;
        }
        let flower = [
            f64::from(f[0]) + 0.5,
            f64::from(f[1]) + f64::from(0.6_f32),
            f64::from(f[2]) + 0.5,
        ];
        if m.distance_to(flower) > 1.0 {
            self.hover = Some(flower);
            self.set_wanted(m);
            return;
        }
        let hover = *self.hover.get_or_insert(flower);
        let arrived = m.distance_to(hover) <= 0.1;
        if !arrived && self.ticks > 600 {
            drop_flower(m);
            return;
        }
        let mut set_wanted = true;
        if arrived {
            if m.random.next_int_bound(25).unwrap_or(1) == 0 {
                let x = flower[0] + Self::offset(m);
                let z = flower[2] + Self::offset(m);
                self.hover = Some([x, flower[1], z]);
                m.nav_stop();
            } else {
                set_wanted = false;
            }
            m.look_at(flower);
        }
        if set_wanted {
            self.set_wanted(m);
        }
        self.successful += 1;
        if m.random.next_float() < 0.05 && self.successful > self.last_sound + 60 {
            self.last_sound = self.successful;
            if !m.silent {
                let at = [m.position.x, m.position.y, m.position.z];
                m.outbox
                    .push(MobEvent::Sound("entity.bee.pollinate", at, 1.0, 1.0));
            }
        }
    }
}

/// `BeeLocateHiveGoal`: the nearest bee home with room within 20 blocks,
/// skipping the ones `BeeGoToHiveGoal` gave up on (unless that is all).
#[derive(Clone, Debug)]
struct LocateHive;
impl Goal for LocateHive {
    goal_clone!();
    fn name(&self) -> &'static str {
        "BeeLocateHiveGoal"
    }
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let b = get(m);
        let usable = b.is_some_and(|b| b.hive_cooldown == 0 && b.hive.is_none())
            && wants_to_enter_hive(m, cx.w);
        usable && calm(m, cx.w)
    }
    fn can_continue(&mut self, _m: &mut Mob, _cx: &mut Cx) -> bool {
        false
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        st(m).hive_cooldown = 200;
        let hives = hives_with_space(m, cx.w);
        let b = st(m);
        let pick = hives
            .iter()
            .find(|h| !b.hive_blacklist.contains(h))
            .copied();
        if pick.is_none() && !hives.is_empty() {
            b.hive_blacklist.clear();
        }
        b.hive = pick.or_else(|| hives.first().copied()).or(b.hive);
    }
}

/// `findNearbyHivesWithSpace`: the bee homes (`PoiTypeTags.BEE_HOME`)
/// within 20 blocks whose hive has room, nearest first.
fn hives_with_space(m: &Mob, w: &MobWorld) -> Vec<[i32; 3]> {
    let here = block_pos(m);
    let dist = |p: &[i32; 3]| {
        let d = |i: usize| i64::from(p[i] - here[i]);
        d(0) * d(0) + d(1) * d(1) + d(2) * d(2)
    };
    let mut hives: Vec<[i32; 3]> = w
        .world
        .block_entities
        .iter()
        .filter_map(|(&(x, y, z), e)| match e {
            crate::containers::BlockEntity::Beehive(h) if !h.full() => Some([x, y, z]),
            _ => None,
        })
        .filter(|p| {
            dist(p) <= 20 * 20 && w.has_tag("minecraft:beehives", w.block_name(p[0], p[1], p[2]))
        })
        .collect();
    hives.sort_by_key(|p| (dist(p), *p));
    hives
}

/// `BeeGoToHiveGoal`: home when it wants to go in.
#[derive(Clone, Debug, Default)]
struct GoToHive {
    travelling: i32,
    last_path: Option<super::path::Path>,
    stuck: i32,
}
impl GoToHive {
    fn reached(m: &Mob, p: [i32; 3]) -> bool {
        closer_than(m, p, 2)
            || m.ai
                .nav
                .path
                .as_ref()
                .is_some_and(|path| path.target == p && path.reached && path.is_done())
    }
    fn drop_and_blacklist(&mut self, m: &mut Mob) {
        let b = st(m);
        if let Some(h) = b.hive {
            b.hive_blacklist.push(h);
            while b.hive_blacklist.len() > 3 {
                b.hive_blacklist.remove(0);
            }
        }
        drop_hive(m);
    }
    fn pathfind_directly(m: &mut Mob, w: &MobWorld, p: [i32; 3]) -> bool {
        let close_enough = if closer_than(m, p, 3) { 1 } else { 2 };
        m.ai.nav.max_visited_multiplier = 10.0;
        let path = m.create_path_to(w, p, close_enough);
        m.nav_move_to_path(w, path, 1.0);
        m.ai.nav.path.as_ref().is_some_and(|path| path.reached)
    }
}
impl Goal for GoToHive {
    goal_clone!();
    fn name(&self) -> &'static str {
        "BeeGoToHiveGoal"
    }
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let usable = get(m).and_then(|b| b.hive).is_some_and(|h| {
            !too_far(m, h)
                && m.ai.home.is_none()
                && wants_to_enter_hive(m, cx.w)
                && !Self::reached(m, h)
                && cx
                    .w
                    .has_tag("minecraft:beehives", cx.w.block_name(h[0], h[1], h[2]))
        });
        usable && calm(m, cx.w)
    }
    fn start(&mut self, _m: &mut Mob, _cx: &mut Cx) {
        self.travelling = 0;
        self.stuck = 0;
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        self.travelling = 0;
        self.stuck = 0;
        m.nav_stop();
        m.ai.nav.max_visited_multiplier = 1.0;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(h) = get(m).and_then(|b| b.hive) else {
            return;
        };
        self.travelling += 1;
        if self.travelling > reduced(2400) {
            self.drop_and_blacklist(m);
        } else if !m.ai.nav.is_in_progress() {
            if !closer_than(m, h, 16) {
                if too_far(m, h) {
                    drop_hive(m);
                } else {
                    pathfind_randomly_towards(m, cx.w, h);
                }
            } else if !Self::pathfind_directly(m, cx.w, h) {
                self.drop_and_blacklist(m);
            } else if let Some(last) = &self.last_path
                && m.ai
                    .nav
                    .path
                    .as_ref()
                    .is_some_and(|p| p.same_as(Some(last)))
            {
                self.stuck += 1;
                if self.stuck > 60 {
                    drop_hive(m);
                    self.stuck = 0;
                }
            } else {
                self.last_path = m.ai.nav.path.clone();
            }
        }
    }
}

/// `BeeGoToKnownFlowerGoal`: back to the remembered flower after 600 ticks
/// without nectar.
#[derive(Clone, Debug, Default)]
struct GoToKnownFlower {
    travelling: i32,
}
impl Goal for GoToKnownFlower {
    goal_clone!();
    fn name(&self) -> &'static str {
        "BeeGoToKnownFlowerGoal"
    }
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let usable = get(m).is_some_and(|b| {
            b.flower.is_some_and(|f| {
                m.ai.home.is_none() && b.ticks_without_nectar > 600 && !closer_than(m, f, 2)
            })
        });
        usable && calm(m, cx.w)
    }
    fn start(&mut self, _m: &mut Mob, _cx: &mut Cx) {
        self.travelling = 0;
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        self.travelling = 0;
        m.nav_stop();
        m.ai.nav.max_visited_multiplier = 1.0;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(f) = get(m).and_then(|b| b.flower) else {
            return;
        };
        self.travelling += 1;
        if self.travelling > reduced(2400) {
            drop_flower(m);
        } else if !m.ai.nav.is_in_progress() {
            if too_far(m, f) {
                drop_flower(m);
            } else {
                pathfind_randomly_towards(m, cx.w, f);
            }
        }
    }
}

/// `BeeGrowCropGoal`: a bee with nectar and a hive grows crops below it.
#[derive(Clone, Debug)]
struct GrowCrop;
impl Goal for GrowCrop {
    goal_clone!();
    fn name(&self) -> &'static str {
        "BeeGrowCropGoal"
    }
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // The 0.3 roll comes only after the crop count: it draws randomness.
        let usable = get(m).is_none_or(|b| b.crops_grown < 10)
            && m.random.next_float() >= 0.3
            && has_nectar(m)
            && hive_valid(m, cx.w);
        usable && calm(m, cx.w)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.random.next_int_bound(reduced(30)).unwrap_or(1) != 0 {
            return;
        }
        let here = block_pos(m);
        for i in 1..=2 {
            let p = [here[0], here[1] - i, here[2]];
            if let Some(state) = grown(cx.w, p) {
                // The growth sparks (level event 2011), then the crop.
                cx.events.push(MobEvent::LevelEvent {
                    id: 2011,
                    pos: p,
                    data: 15,
                });
                cx.events.push(MobEvent::SetBlock { pos: p, state });
                st(m).crops_grown += 1;
            }
        }
    }
}
/// The state a bee grows a `bee_growables` block to, if it can grow.
fn grown(w: &MobWorld, p: [i32; 3]) -> Option<horizon_world::registry::BlockStateId> {
    let name = w.block_name(p[0], p[1], p[2]);
    if !w.has_tag("minecraft:bee_growables", name) {
        return None;
    }
    let state = w.registry.state(w.world.block(p[0], p[1], p[2]))?;
    let (key, max) = match name {
        "minecraft:beetroots" => ("age", 3),
        // TorchflowerCropBlock.getStateForAge(2): the flower itself.
        "minecraft:torchflower_crop" => {
            let age: i32 = state.properties.get("age")?.parse().ok()?;
            return if age + 1 >= 2 {
                w.registry.default_state("minecraft:torchflower")
            } else {
                let mut s = state.clone();
                s.properties.insert("age".into(), (age + 1).to_string());
                w.registry.id(&s)
            };
        }
        "minecraft:wheat" | "minecraft:carrots" | "minecraft:potatoes" => ("age", 7),
        "minecraft:melon_stem" | "minecraft:pumpkin_stem" => ("age", 7),
        "minecraft:sweet_berry_bush" => ("age", 3),
        // CaveVinesBlock.performBonemeal: berries.
        "minecraft:cave_vines" | "minecraft:cave_vines_plant" => {
            if state.properties.get("berries").map(String::as_str) == Some("true") {
                return None;
            }
            let mut s = state.clone();
            s.properties.insert("berries".into(), "true".into());
            return w.registry.id(&s);
        }
        _ => return None,
    };
    let age: i32 = state.properties.get(key)?.parse().ok()?;
    if age >= max {
        return None;
    }
    let mut s = state.clone();
    s.properties.insert(key.into(), (age + 1).to_string());
    w.registry.id(&s)
}

/// `BeeWanderGoal`: hover to a random spot ahead (or back towards a far hive).
#[derive(Clone, Debug)]
struct Wander;
impl Goal for Wander {
    goal_clone!();
    fn name(&self) -> &'static str {
        "BeeWanderGoal"
    }
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, _cx: &mut Cx) -> bool {
        m.ai.nav.is_done() && m.random.next_int_bound(10).unwrap_or(1) == 0
    }
    fn can_continue(&mut self, m: &mut Mob, _cx: &mut Cx) -> bool {
        m.ai.nav.is_in_progress()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        // Back towards a valid hive farther than 24 blocks, else ahead.
        let far_hive = get(m)
            .and_then(|b| b.hive)
            .filter(|&h| hive_valid(m, cx.w) && !closer_than(m, h, 24));
        let dir = match far_hive {
            Some(h) => {
                let v = [
                    f64::from(h[0]) + 0.5 - m.position.x,
                    f64::from(h[1]) + 0.5 - m.position.y,
                    f64::from(h[2]) + 0.5 - m.position.z,
                ];
                // Vec3.normalize.
                let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                if len < 1.0E-5 {
                    [0.0; 3]
                } else {
                    v.map(|c| c / len)
                }
            }
            None => m.view_vector(),
        };
        let max_rad = f64::from(std::f32::consts::FRAC_PI_2);
        let at = m
            .hover_random_pos(cx.w, 8, 7, dir[0], dir[2], max_rad, 3, 1)
            .or_else(|| m.air_and_water_random_pos(cx.w, 8, 4, -2, dir[0], dir[2]));
        if let Some(at) = at {
            let p = [
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            ];
            let path = m.create_path_to(cx.w, p, 1);
            m.nav_move_to_path(cx.w, path, 1.0);
        }
    }
}

/// `FlyingPathNavigation.isStableDestination` for bees: anything above
/// something not air.
pub fn stable_destination(w: &MobWorld, p: [i32; 3]) -> bool {
    !w.facts.is_air(w.world.block(p[0], p[1] - 1, p[2]))
}
/// `Bee.addAdditionalSaveData` (and NeutralMob's `anger_end_time`).
pub fn to_nbt(
    m: &Mob,
    map: &mut horizon_core::nbt::Compound,
    uuid_of: &mut impl FnMut(u32) -> Option<[i32; 4]>,
) {
    use horizon_core::nbt::Tag;
    let b = get(m).cloned().unwrap_or_default();
    for (key, pos) in [("hive_pos", b.hive), ("flower_pos", b.flower)] {
        match pos {
            Some(p) => {
                map.insert(key.into(), Tag::IntArray(p.to_vec()));
            }
            None => {
                map.remove(&key.into());
            }
        }
    }
    map.insert("HasNectar".into(), Tag::Byte(i8::from(has_nectar(m))));
    map.insert("HasStung".into(), Tag::Byte(i8::from(has_stung(m))));
    map.insert(
        "TicksSincePollination".into(),
        Tag::Int(b.ticks_without_nectar),
    );
    map.insert("CannotEnterHiveTicks".into(), Tag::Int(b.stay_out_of_hive));
    map.insert("CropsGrownSincePollination".into(), Tag::Int(b.crops_grown));
    map.insert("anger_end_time".into(), Tag::Long(b.anger_end));
    // `NeutralMob.addPersistentAngerSaveData`: `storeNullable`, nothing when
    // the bee has no target. A mob target read from the save but not yet
    // resolved in the level keeps the loaded UUID.
    if let Some(uuid) = b.angry_at_ref {
        map.insert("angry_at".into(), Tag::IntArray(uuid.to_vec()));
        return;
    }
    match b.angry_at {
        Some(Who::Mob(0)) => {}
        target => match target.and_then(|who| crate::entity_nbt::who_uuid(who, uuid_of)) {
            Some(uuid) => {
                map.insert("angry_at".into(), Tag::IntArray(uuid.to_vec()));
            }
            None => {
                map.remove(&"angry_at".into());
            }
        },
    }
}
/// `TagValueInput.getBooleanOr`: any numeric tag, by its `byteValue`
/// (integral tags keep their low byte; float and double floor first).
fn numeric_flag(tag: Option<&horizon_core::nbt::Tag>) -> Option<bool> {
    use horizon_core::nbt::Tag;
    Some(match tag? {
        Tag::Byte(v) => *v != 0,
        Tag::Short(v) => *v & 0xFF != 0,
        Tag::Int(v) => *v & 0xFF != 0,
        Tag::Long(v) => *v & 0xFF != 0,
        Tag::Float(b) => (f32::from_bits(*b).floor() as i32) & 0xFF != 0,
        Tag::Double(b) => (f64::from_bits(*b).floor() as i32) & 0xFF != 0,
        _ => return None,
    })
}
/// `TagValueInput.getLong`: any numeric tag, by its `longValue`
/// (`DoubleTag.longValue` floors; `FloatTag.longValue` truncates).
fn numeric_long(tag: Option<&horizon_core::nbt::Tag>) -> Option<i64> {
    use horizon_core::nbt::Tag;
    Some(match tag? {
        Tag::Byte(v) => i64::from(*v),
        Tag::Short(v) => i64::from(*v),
        Tag::Int(v) => i64::from(*v),
        Tag::Long(v) => *v,
        Tag::Float(b) => f32::from_bits(*b) as i64,
        Tag::Double(b) => f64::from_bits(*b).floor() as i64,
        _ => return None,
    })
}
/// `NeutralMob.setTimeToRemainAngry` for a legacy `AngerTime` read at load:
/// the remaining ticks become an absolute end at the level's game time.
pub fn finish_load(m: &mut Mob, game_time: i64) {
    let b = st(m);
    if let Some(remaining) = b.anger_time.take() {
        b.anger_end = game_time.wrapping_add(remaining);
    }
}
/// `Bee.readAdditionalSaveData`.
pub fn from_nbt(m: &mut Mob, tag: &horizon_core::nbt::Tag) {
    use horizon_core::nbt::Tag;
    // `getIntOr`: any numeric tag, by its `intValue` (`Mth.floor` for float
    // and double, narrowing for long).
    let int = |k: &str| tag.get(k).and_then(crate::nbt_path::int_value);
    let pos = |k: &str| match tag.get(k) {
        Some(Tag::IntArray(p)) if p.len() == 3 => Some([p[0], p[1], p[2]]),
        _ => None,
    };
    set_has_nectar(m, numeric_flag(tag.get("HasNectar")).unwrap_or(false));
    set_has_stung(m, numeric_flag(tag.get("HasStung")).unwrap_or(false));
    // `NeutralMob.readPersistentAngerSaveData`: `anger_end_time` by
    // `getLong`; absent, the legacy `AngerTime` by `getInt`, turned into an
    // end time by `setTimeToRemainAngry` (see `finish_load`); both absent,
    // -1.
    let (anger_end, anger_time) = match numeric_long(tag.get("anger_end_time")) {
        Some(end) => (end, None),
        None => match int("AngerTime") {
            Some(remaining) => (-1, Some(i64::from(remaining))),
            None => (-1, None),
        },
    };
    // `EntityReference.read`: the player's UUID is the player, any other one a
    // mob the level may not have resolved yet (kept as its UUID beside the
    // `Who::Mob(0)` sentinel until the level answers for it).
    let angry_at_uuid = crate::save::uuid_from_tag(tag.get("angry_at"));
    let angry_at_ref = match angry_at_uuid {
        Some(uuid) if uuid != crate::entity_nbt::player_uuid() => Some(uuid),
        _ => None,
    };
    let angry_at = match angry_at_uuid {
        Some(uuid) if uuid == crate::entity_nbt::player_uuid() => Some(Who::Player),
        Some(_) => Some(Who::Mob(0)),
        None => None,
    };
    let b = st(m);
    b.ticks_without_nectar = int("TicksSincePollination").unwrap_or(0);
    b.stay_out_of_hive = int("CannotEnterHiveTicks").unwrap_or(0);
    b.crops_grown = int("CropsGrownSincePollination").unwrap_or(0);
    b.hive = pos("hive_pos");
    b.flower = pos("flower_pos");
    b.anger_end = anger_end;
    b.anger_time = anger_time;
    b.angry_at = angry_at;
    b.angry_at_ref = angry_at_ref;
}

#[cfg(test)]
mod tests {
    use super::sting;
    use crate::mobs::goals::Cx;
    use crate::mobs::world::with_test_world;
    use crate::mobs::{Mob, MobEvent, Species, Who, sensor_scan_tests::kind};
    use horizon_core::geometry::Vec3;

    fn bee() -> Mob {
        let mut kind = kind();
        let k = std::sync::Arc::make_mut(&mut kind);
        k.id = "minecraft:bee".into();
        k.species = Species::Bee;
        k.attack_damage = 2.0;
        Mob::new(3, kind, Vec3::ZERO, 0.0)
    }

    /// `NeutralMob.updatePersistentAnger`: anger at the player ends on
    /// Peaceful, as for a creative or spectator player (#11377).
    #[test]
    #[ignore = "daily"]
    fn peaceful_ends_a_bees_anger_at_the_player() {
        assert!(
            with_test_world(&[], |w, _| {
                for (difficulty, still_angry) in [(2, true), (0, false)] {
                    let mut w = w.clone();
                    w.player = Some(crate::mobs::world::test_player(Vec3::new(1.0, 0.0, 0.0)));
                    w.difficulty =
                        crate::mobs::spawning::LocalDifficulty::new(difficulty, 18000, 0, 0.0);
                    let mut m = bee();
                    let b = super::st(&mut m);
                    b.angry_at = Some(Who::Player);
                    b.anger_end = w.game_time + 400;
                    super::update_persistent_anger(&mut m, &w);
                    let angry = super::get(&m).is_some_and(|b| b.angry_at.is_some());
                    assert_eq!(angry, still_angry, "difficulty {difficulty}");
                }
            }),
            "vanilla data is missing"
        );
    }

    /// `BeeGrowCropGoal.tick`: level event 2011 (data 15) comes before the
    /// crop's new state (#11377).
    #[test]
    #[ignore = "daily"]
    fn a_bee_sparks_a_crop_before_growing_it() {
        use crate::mobs::goals::Goal;
        crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                let wheat = registry.default_state("minecraft:wheat").unwrap();
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                world.set(0, 63, 0, wheat).unwrap();
            },
            |w, _| {
                let mut m = bee();
                m.position = Vec3::new(0.5, 64.0, 0.5);
                let mut test_level = crate::health::TestLevel::new(1);
                let mut events = Vec::new();
                // The goal grows on a 1-in-reduced(30) roll.
                for _ in 0..1000 {
                    if !events.is_empty() {
                        break;
                    }
                    let mut cx = Cx {
                        w,
                        level: &mut test_level.level(),
                        events: &mut events,
                    };
                    super::GrowCrop.tick(&mut m, &mut cx);
                }
                assert!(
                    matches!(
                        events[..],
                        [
                            MobEvent::LevelEvent {
                                id: 2011,
                                pos: [0, 63, 0],
                                data: 15
                            },
                            MobEvent::SetBlock {
                                pos: [0, 63, 0],
                                ..
                            }
                        ]
                    ),
                    "{events:?}"
                );
            },
        );
    }

    /// `Bee.doHurtTarget` on Normal: a mob is poisoned for 10 seconds (200 ticks).
    #[test]
    #[ignore = "daily"]
    fn a_bee_sting_asks_for_ten_seconds_of_poison_on_normal() {
        assert!(
            with_test_world(&[], |w, _| {
                let mut m = bee();
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(1);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                sting(&mut m, Who::Mob(9), &mut cx);
                assert!(events.iter().any(|e| matches!(
                    e,
                    MobEvent::Sting {
                        target: Who::Mob(9),
                        poison_ticks: 200,
                        ..
                    }
                )));
            }),
            "vanilla data is missing"
        );
    }

    /// `NeutralMob.isAngryAtAllPlayers`: with `universal_anger` on and no
    /// persistent anger target left, a bee still angry at the player targets
    /// them; with the rule off it targets no one.
    #[test]
    #[ignore = "daily"]
    fn universal_anger_lets_an_angry_bee_pick_the_player() {
        assert!(
            with_test_world(&[], |w, _| {
                for rule in [false, true] {
                    let mut w = w.clone();
                    w.player = Some(crate::mobs::world::test_player(Vec3::new(1.0, 0.0, 0.0)));
                    w.universal_anger = rule;
                    let mut m = bee();
                    let b = super::st(&mut m);
                    b.angry_at = None;
                    b.anger_end = w.game_time + 400;
                    m.ai.goals.add(1, super::BecomeAngryTarget::new());
                    let mut random = crate::health::TestLevel::new(1);
                    let mut events = Vec::new();
                    let mut cx = Cx {
                        w: &w,
                        level: &mut random.level(),
                        events: &mut events,
                    };
                    let mut goals = std::mem::take(&mut m.ai.goals);
                    for _ in 0..200 {
                        goals.tick(&mut m, &mut cx);
                    }
                    let targeted = m.ai.target == Some(Who::Player);
                    m.ai.goals = goals;
                    assert_eq!(targeted, rule, "universal_anger {rule}");
                }
            }),
            "vanilla data is missing"
        );
    }

    /// `NeutralMob.addPersistentAngerSaveData` and
    /// `readPersistentAngerSaveData`: `anger_end_time` and `angry_at`, the
    /// reference to the player the bee is angry at (`Bee` keeps the anger
    /// itself). `mob_to_nbt`/`mob_from_nbt` are the pair `Game::mob_tree_nbt`
    /// and `Game::load_mob` go through. Horizon modelled the target in
    /// `Bee.angry_at` and wrote only the timer, so a bee that had stung a
    /// player came back with its anger still counting but no one to attack.
    #[test]
    fn a_bees_anger_target_survives_a_save() {
        use crate::entity_nbt::{mob_from_nbt, mob_to_nbt, player_uuid};
        use horizon_core::nbt::Tag;
        let mut m = bee();
        {
            let b = super::st(&mut m);
            b.anger_end = 500;
            b.angry_at = Some(Who::Player);
        }
        let saved = mob_to_nbt(&m, [1, 2, 3, 4], None, None, |_| None);
        assert_eq!(
            saved.get("angry_at"),
            Some(&Tag::IntArray(player_uuid().to_vec())),
            "the save names the player"
        );
        let types = std::collections::HashMap::from([(m.kind.id.clone(), m.kind.clone())]);
        let back = mob_from_nbt(&saved, &types, 2, None).unwrap();
        let b = super::get(&back).unwrap();
        assert_eq!(b.angry_at, Some(Who::Player), "the reloaded target");
        assert_eq!(b.anger_end, 500, "the reloaded timer");
        // `storeNullable`: a calm bee writes no `angry_at`, even over a
        // compound that still names one.
        let calm = bee();
        let saved = mob_to_nbt(&calm, [1, 2, 3, 4], Some(&saved), None, |_| None);
        assert_eq!(saved.get("angry_at"), None, "no target, no key");
        // Anger at a mob: the loaded UUID is kept beside the sentinel until
        // the level resolves it, and a save writes it back as it was read.
        let mut raw = mob_to_nbt(&bee(), [1, 2, 3, 4], None, None, |_| None);
        if let Tag::Compound(map) = &mut raw {
            map.insert("angry_at".into(), Tag::IntArray(vec![9, 8, 7, 6]));
            map.insert("anger_end_time".into(), Tag::Long(500));
        }
        let back = mob_from_nbt(&raw, &types, 3, None).unwrap();
        let b = super::get(&back).unwrap();
        assert_eq!(b.angry_at, Some(Who::Mob(0)), "unresolved sentinel");
        assert_eq!(b.angry_at_ref, Some([9, 8, 7, 6]), "the loaded UUID");
        let again = mob_to_nbt(&back, [1, 2, 3, 4], None, None, |_| None);
        assert_eq!(
            again.get("angry_at"),
            Some(&Tag::IntArray(vec![9, 8, 7, 6])),
            "written back as read"
        );
    }

    /// `Bee.readAdditionalSaveData` and
    /// `NeutralMob.readPersistentAngerSaveData` read every number through
    /// `TagValueInput`'s any-numeric getters: a short, long, float or double
    /// tag converts by `intValue`/`longValue`/`byteValue`, `anger_end_time`
    /// absent falls back to the legacy `AngerTime` remaining ticks, and
    /// `setTimeToRemainAngry` anchors that at the level's game time.
    #[test]
    fn a_bees_saved_numbers_read_as_any_numeric_tag() {
        use horizon_core::nbt::Tag;
        let load = |fields: Vec<(&str, Tag)>| {
            let mut m = bee();
            let tag = Tag::compound(fields);
            super::from_nbt(&mut m, &tag);
            m
        };
        let m = load(vec![
            ("HasNectar", Tag::Short(1)),
            ("HasStung", Tag::Long(2)),
            ("TicksSincePollination", Tag::Short(5)),
            ("CannotEnterHiveTicks", Tag::Long(7)),
            ("CropsGrownSincePollination", Tag::Double(9.9_f64.to_bits())),
            ("anger_end_time", Tag::Int(123)),
        ]);
        let b = super::get(&m).unwrap();
        assert!(super::has_nectar(&m), "a short 1 is nectar");
        assert!(super::has_stung(&m), "a long 2 has stung");
        assert_eq!(b.ticks_without_nectar, 5);
        assert_eq!(b.stay_out_of_hive, 7);
        assert_eq!(b.crops_grown, 9, "a double floors to its intValue");
        assert_eq!(b.anger_end, 123, "anger_end_time by getLong, any numeric");
        assert_eq!(b.anger_time, None);

        // `getBooleanOr` by byteValue: 256 keeps low byte 0, so no nectar.
        let m = load(vec![("HasNectar", Tag::Double(256.0_f64.to_bits()))]);
        assert!(!super::has_nectar(&m));
        // `getLong` floors a double (`DoubleTag.longValue`).
        let m = load(vec![("anger_end_time", Tag::Double((-1.5_f64).to_bits()))]);
        assert_eq!(super::get(&m).unwrap().anger_end, -2);
        let m = load(vec![("anger_end_time", Tag::Float(300.9_f32.to_bits()))]);
        assert_eq!(super::get(&m).unwrap().anger_end, 300);

        // No `anger_end_time`: the legacy `AngerTime` is ticks remaining,
        // settled against the game time by `finish_load`.
        for saved in [
            Tag::Int(600),
            Tag::Long(600),
            Tag::Double(600.9_f64.to_bits()),
        ] {
            let mut m = load(vec![("AngerTime", saved)]);
            let b = super::get(&m).unwrap();
            assert_eq!(b.anger_end, -1, "unset until the clock is known");
            assert_eq!(b.anger_time, Some(600));
            super::finish_load(&mut m, 1000);
            let b = super::get(&m).unwrap();
            assert_eq!(b.anger_end, 1600, "setTimeToRemainAngry at load");
            assert_eq!(b.anger_time, None);
        }
        // Both present: `anger_end_time` wins. Neither: -1, as vanilla.
        let m = load(vec![
            ("anger_end_time", Tag::Long(42)),
            ("AngerTime", Tag::Int(600)),
        ]);
        let b = super::get(&m).unwrap();
        assert_eq!(b.anger_end, 42);
        assert_eq!(b.anger_time, None);
        let m = load(vec![]);
        let b = super::get(&m).unwrap();
        assert_eq!(b.anger_end, -1);
        assert_eq!(b.anger_time, None);
    }
}

#[cfg(test)]
#[path = "eyeblossom_poison_tests.rs"]
mod eyeblossom_poison_tests;
