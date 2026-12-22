//! Camels (`Camel`): ridden by two, sitting down and standing up now and
//! then, dashing instead of jumping, eating cactus, always "tame".
use super::{
    Mob, MobEvent, MobWorld,
    anim::{Poses, State},
    goals::{
        AnimalPanic, BrainLookAround, Breed, Cx, Float, FollowParent, Goal, LookAtPlayer, MOVE,
        Stroll, Tempt, goal_clone,
    },
};
use horizon_core::geometry::trig::Mth;
use horizon_core::geometry::{Aabb, Vec3};
use horizon_core::random::{LegacyRandom, RandomSource};
use horizon_world::native_load_context::LoopContext;
use std::collections::HashMap;

// Camel state: `egg_time` the mob age of the last pose change (it may be
// negative: a camel finalized at age 0 stood up 53 ticks "ago"),
// `camel_sitting` whether it sits, `anim_ticks` the dash cooldown, `flag2` dashing, `ints[0]` the
// idle animation timeout. AnimState states: sit, sit pose, stand up, idle,
// dash.
const SIT_DOWN: i64 = 40;
const STAND_UP: i64 = 52;
pub const DASH_COOLDOWN: i32 = 55;

pub fn register(m: &mut Mob) {
    m.extra.tame = true;
    let tempt = m.kind.tempt.clone();
    let g = &mut m.ai.goals;
    // CamelAi speed modifiers (times the 0.09 movement speed attribute).
    g.add(0, Float);
    g.add(1, CamelPanic(AnimalPanic::new(4.0)));
    g.add(2, Breed::new(1.0));
    g.add(3, CamelTempt(Tempt::new(2.5, tempt, false)));
    // CamelAi's `triggerIf(Predicate.not(Camel::refuseToMove), ...)` around
    // BabyFollowAdult and RandomStroll: neither gives a sitting camel a walk
    // target (the move control would stand it up for one).
    g.add(4, FollowWhenStanding(FollowParent::new(2.5)));
    // `triggerIf(!refuseToMove, SetWalkTargetFromLookTarget.create(2.0, 3))`
    // shares the idle movement RunOne with the gated stroll; ahead of it here.
    g.add(5, WalkToLookTarget { target_block: None });
    g.add(5, Stroll::new(2.0).gate(|m, _| !refuse_to_move(m)));
    g.add(5, RandomSitting);
    g.add(6, LookAtPlayer::new(6.0));
    // CamelAi: the brain's `RandomLookAround`, not the goal of that name.
    g.add(7, BrainLookAround::new((150, 250), 30.0, 0.0, 0.0));
    // finalizeSpawn: fully standing.
    reset_pose_to_full_stand(m);
}
/// `CamelAi.initIdleActivity`'s `FollowTemptation(camel -> 2.5F, camel ->
/// camel.isBaby() ? 2.5 : 3.5)`: an adult camel stops 3.5 blocks from the
/// player holding its food, a baby 2.5 (a camel husk is never a baby).
#[derive(Clone, Debug)]
struct CamelTempt(Tempt);
impl Goal for CamelTempt {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop_distance = if m.is_baby() { 2.5 } else { 3.5 };
        self.0.tick(m, cx);
    }
}
/// `SetWalkTargetFromLookTarget.create(2.0, 3)` of `CamelAi`'s idle
/// movement behaviours, under the same `triggerIf(!refuseToMove, …)` as the
/// stroll: walk toward the player being looked at
/// (`SetEntityLookTargetSometimes(PLAYER, 6.0, 30..60)`) while farther than
/// 3 blocks from it, at speed 2.0. The random look point sits ~1 block
/// away — inside the close-enough distance — so it draws no walk.
#[derive(Clone, Debug)]
struct WalkToLookTarget {
    /// The block the current walk targets (the player's, refreshed in
    /// `tick` as in the behaviour, which re-reads the look target).
    target_block: Option<[i32; 3]>,
}
impl WalkToLookTarget {
    /// Whether the current look target is the selected player's eye (some
    /// look goal aimed there recently): a random look point, or none, does
    /// not count — the behaviour walks only to what is being looked at.
    fn looking_at_player(m: &Mob, cx: &Cx) -> bool {
        // `cooldown` is the look control's recently-aimed timer (`set_look_at`
        // refreshes it): an expired look leaves stale coordinates behind, and
        // only a live one counts.
        m.ai.look.cooldown > 0
            && cx.w.selected_player().is_some_and(|p| {
                let wanted = Vec3::new(
                    m.ai.look.wanted[0],
                    m.ai.look.wanted[1],
                    m.ai.look.wanted[2],
                );
                wanted.distance_squared(Vec3::new(p.eye[0], p.eye[1], p.eye[2])) <= 0.25
            })
    }
    fn block_of(at: Vec3) -> [i32; 3] {
        [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ]
    }
}
impl Goal for WalkToLookTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if refuse_to_move(m) || !Self::looking_at_player(m, cx) || !m.can_see_player(cx.w, 6.0) {
            return false;
        }
        let Some(at) = cx.w.selected_player().map(|p| p.position) else {
            return false;
        };
        if m.distance_sqr(at) <= 3.0 * 3.0 {
            return false;
        }
        let block = Self::block_of(at);
        // Within the path's arrival tolerance (block-Manhattan, as the
        // pathfinder measures it) the path would be just the current node:
        // starting it would spin in place instead of approaching.
        let from = Self::block_of(m.position);
        let manhattan =
            (block[0] - from[0]).abs() + (block[1] - from[1]).abs() + (block[2] - from[2]).abs();
        if manhattan <= 3 {
            return false;
        }
        m.ai.pending_path = m.create_path_to(cx.w, block, 3);
        if m.ai.pending_path.is_some() {
            self.target_block = Some(block);
        }
        m.ai.pending_path.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !refuse_to_move(m)
            && !m.ai.nav.is_done()
            && Self::looking_at_player(m, cx)
            && cx.w.selected_player().is_some_and(|p| {
                let distance = m.distance_sqr(p.position);
                distance > 3.0 * 3.0 && distance <= 6.0 * 6.0
            })
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 2.0);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        // The behaviour re-reads the look target every tick: follow the
        // player to its current block instead of the one at goal start.
        if refuse_to_move(m) || !Self::looking_at_player(m, cx) {
            return;
        }
        let Some(at) = cx.w.selected_player().map(|p| p.position) else {
            return;
        };
        let block = Self::block_of(at);
        if self.target_block != Some(block)
            && let Some(path) = m.create_path_to(cx.w, block, 3)
        {
            m.nav_move_to_path(cx.w, Some(path), 2.0);
            self.target_block = Some(block);
        }
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.target_block = None;
        m.nav_stop();
    }
}

/// `CamelAi`'s `triggerIf(Predicate.not(Camel::refuseToMove),
/// BabyFollowAdult.create(...))`: a sitting camel does not start following an
/// adult, whose walk target would stand it up.
#[derive(Clone, Debug)]
struct FollowWhenStanding(FollowParent);
impl Goal for FollowWhenStanding {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !refuse_to_move(m) && self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx);
    }
}
fn pose_time(m: &Mob) -> i64 {
    i64::from(m.age) - i64::from(m.extra.egg_time)
}
pub fn sitting(m: &Mob) -> bool {
    m.extra.camel_sitting
}
/// `Camel.getDefaultDimensions` for `Pose.SITTING`: the adult camel's box
/// 1.43 lower with its eyes at 0.845, or a baby's 0.425 tall box with its
/// eyes at 0.41. Standing, an adult has the type's box and a baby
/// `BABY_STANDING_DIMENSIONS` (the species' baby size).
pub fn sitting_dims(baby: bool) -> (f32, f32, f32) {
    if baby {
        (0.95, 0.425, 0.41)
    } else {
        (1.7, 2.375 - 1.43, 0.845)
    }
}
pub fn in_transition(m: &Mob) -> bool {
    pose_time(m) < if sitting(m) { SIT_DOWN } else { STAND_UP }
}
/// `Camel.getPoseTime` of a client mob from the `LAST_POSE_CHANGE_TICK` it
/// was sent and the client's game time, and whether that value says it sits.
fn client_pose(m: &Mob, game_time: i64) -> (i64, bool) {
    let tick = m.extra.pose_change_tick;
    (game_time - tick.abs(), tick < 0)
}
/// The camel's `LAST_POSE_CHANGE_TICK` as the server sends it: in game time
/// (a mob counts its own age), negative while sitting.
pub fn synced_pose_tick(m: &Mob, game_time: i64) -> i64 {
    // `egg_time` is a mob age: the game time of the last tick tells which
    // game time that age was, however long the mob has not ticked since.
    let now = m
        .extra
        .pose_epoch
        .map_or(game_time, |epoch| epoch + i64::from(m.age));
    let tick = (now - pose_time(m)).max(0);
    if sitting(m) { -tick.max(1) } else { tick }
}
/// `Entity.onSyncedDataUpdated` for the pose tick of a client mob: its sign
/// is whether it sits. `client_tick` keeps `egg_time` (in the mob's age, for
/// `refuse_to_move`) with it.
pub fn set_synced_pose_tick(m: &mut Mob, tick: i64) {
    m.extra.pose_change_tick = tick;
    m.extra.camel_sitting = tick < 0;
}
/// A mob's age counts up by one in its tick; a camel also notes the game time
/// that age matches.
pub fn tick_age(m: &mut Mob, game_time: i64) {
    m.age += 1;
    if is_camel(m.species()) {
        note_tick(m, game_time);
    }
}
fn note_tick(m: &mut Mob, game_time: i64) {
    m.extra.pose_epoch = Some(game_time - i64::from(m.age));
}
/// `Camel.getPoseTime`: put the loaded `LastPoseTick` on the mob's own
/// clock. Zero is game-time zero, and a future tick has negative elapsed
/// time; neither is an instruction to start a new standing transition.
pub fn finish_load(m: &mut Mob, game_time: i64) {
    let tick = m.extra.pose_change_tick;
    let since = (game_time - tick.abs()).min(i64::from(i32::MAX / 2));
    m.extra.egg_time = (i64::from(m.age) - since) as i32;
    note_tick(m, game_time);
}
/// `Camel.getDefaultDimensions`: the standing box, the type's or a baby's
/// `BABY_STANDING_DIMENSIONS` (width and height).
fn standing_dims(m: &Mob) -> (f32, f32) {
    if m.is_baby() {
        (0.95, 1.4)
    } else {
        (m.kind.width as f32, m.kind.height as f32)
    }
}
/// `Camel.canCamelChangePose`: the box of the other pose fits where the camel
/// is (`wouldNotSuffocateAtTargetPose`: no block in the way).
pub fn can_change_pose(m: &Mob, w: &MobWorld) -> bool {
    let (width, height) = if sitting(m) {
        standing_dims(m)
    } else {
        let (width, height, _) = sitting_dims(m.is_baby());
        (width, height)
    };
    let half = f64::from(width) / 2.0;
    let at = m.position;
    w.no_collision(Aabb::new(
        Vec3::new(at.x - half, at.y, at.z - half),
        Vec3::new(at.x + half, at.y + f64::from(height), at.z + half),
    ))
}
/// `Camel.onElasticLeashPull`: a taut lead stands a sitting camel up, once it
/// is not changing pose and has room to stand.
pub fn on_elastic_leash_pull(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if sitting(m) && !in_transition(m) && can_change_pose(m, w) {
        stand_up(m, events);
    }
}
/// `Camel.CamelMoveControl.tick`: a walk target stands the camel up first
/// (not on a lead, not while it is already changing pose, and only with room
/// for the standing box), then the ordinary ground move control runs.
pub fn move_control(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if m.ai.mov.operation == super::control::Operation::MoveTo
        && m.extra.leash.is_none()
        && sitting(m)
        && !in_transition(m)
        && can_change_pose(m, w)
    {
        stand_up(m, events);
    }
    let attr_speed = m.movement_speed();
    m.ground_move_tick(w, attr_speed);
}
/// `Camel.getBodyAnchorAnimationYOffset` at the partial tick 0: how high the
/// seat of the front (`front`) or back rider is on a camel of `height` at
/// `scale`, following it down and up through the sit and stand animations.
fn body_anchor_y(m: &Mob, front: bool, height: f32, scale: f32) -> f64 {
    let age_sit_y_offset = if m.is_baby() { 0.09375 } else { 0.375 };
    let mut base_sit_offset = f64::from(height) - age_sit_y_offset;
    let sitting_height_difference = scale * 1.43;
    let vertical_drop = sitting_height_difference - scale * 0.2;
    let bottom_point = sitting_height_difference - vertical_drop;
    let transition = in_transition(m);
    let sits = sitting(m);
    if transition {
        let duration: i32 = if sits {
            SIT_DOWN as i32
        } else {
            STAND_UP as i32
        };
        let (half_point, flex_point_offset): (i32, f32) = if sits {
            (28, if front { 0.5 } else { 0.1 })
        } else {
            (if front { 24 } else { 32 }, if front { 0.6 } else { 0.35 })
        };
        let time = (pose_time(m) as f32).clamp(0.0, duration as f32);
        let first_part = time < half_point as f32;
        let part = if first_part {
            time / half_point as f32
        } else {
            (time - half_point as f32) / (duration - half_point) as f32
        };
        let flex_point = sitting_height_difference - flex_point_offset * vertical_drop;
        // Mth.lerp.
        let lerp = |delta: f32, a: f32, b: f32| a + delta * (b - a);
        base_sit_offset += f64::from(if sits {
            lerp(
                part,
                if first_part {
                    sitting_height_difference
                } else {
                    flex_point
                },
                if first_part { flex_point } else { bottom_point },
            )
        } else {
            lerp(
                part,
                if first_part {
                    bottom_point - sitting_height_difference
                } else {
                    bottom_point - flex_point
                },
                if first_part {
                    bottom_point - flex_point
                } else {
                    0.0
                },
            )
        });
    }
    if sits && !transition {
        base_sit_offset += f64::from(bottom_point);
    }
    base_sit_offset
}
/// `Camel.getLeashOffset` at the partial tick 0: the lead hangs from the
/// front body anchor (sinking while the camel sits) less 0.2 scaled, and
/// 0.56 of the width ahead.
pub fn leash_offset(m: &Mob) -> [f64; 3] {
    let scale = if m.is_baby() { 0.6 } else { 1.0 };
    [
        0.0,
        body_anchor_y(m, true, m.height(), scale) - f64::from(0.2_f32 * scale),
        f64::from(m.width() * 0.56),
    ]
}
/// `Camel.getPassengerAttachmentPoint` of the first (driver) seat, before
/// the camel's yaw turns it: half a block ahead (scaled by `getAgeScale`, 0.6
/// for a baby) at the body anchor, which sinks while the camel sits.
pub fn passenger_attachment(m: &Mob) -> [f64; 3] {
    passenger_attachment_at(m, 0, 1, false)
}
/// `Camel.getPassengerAttachmentPoint` for the passenger at `index` of `count`
/// (`getPassengers().indexOf`): with more than one aboard the second seat is
/// 0.7 behind the middle, and an `Animal` sits 0.2 further ahead.
pub fn passenger_attachment_at(m: &Mob, index: usize, count: usize, animal: bool) -> [f64; 3] {
    let scale = if m.is_baby() { 0.6 } else { 1.0 };
    let driver = index == 0;
    let height = body_anchor_y(m, driver, m.height(), scale) as f32;
    let mut offset = 0.5_f32;
    if count > 1 {
        if !driver {
            offset = -0.7;
        }
        if animal {
            offset += 0.2;
        }
    }
    [0.0, f64::from(height), f64::from(offset * scale)]
}
/// `Camel.updateWalkAnimation`: the speed the legs go toward and how fast
/// they get there (`WalkAnimationState.update`) for `distance` blocks moved.
/// A camel walks only while it stands and is not dashing, six times the
/// distance up to 1, and eases there at 0.2 (not the default 0.4).
pub fn walk_target(m: &Mob, distance: f32) -> (f32, f32) {
    let dashing = m.anim.states[4].started.is_some();
    let target = if !sitting(m) && !dashing {
        (distance * 6.0).min(1.0)
    } else {
        0.0
    };
    (target, 0.2)
}
/// `Camel.refuseToMove`: sitting or getting up or down.
pub fn refuse_to_move(m: &Mob) -> bool {
    sitting(m) || in_transition(m)
}
/// `Camel.sitDown`.
fn sit_down(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if !sitting(m) {
        sound(m, voice(m, 0), events);
        m.extra.camel_sitting = true;
        m.extra.egg_time = m.age as i32;
        entity_action(m, events);
    }
}
pub fn stand_up(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if sitting(m) {
        sound(m, voice(m, 1), events);
        m.extra.camel_sitting = false;
        m.extra.egg_time = m.age as i32;
        entity_action(m, events);
    }
}
/// `standUpInstantly`.
pub fn stand_up_instantly(m: &mut Mob, events: &mut Vec<MobEvent>) {
    reset_pose_to_full_stand(m);
    entity_action(m, events);
}
/// `Camel.actuallyHurt`: a hurt camel is on its feet before the damage.
pub fn actually_hurt(m: &mut Mob) {
    if is_camel(m.species()) {
        let mut events = Vec::new();
        stand_up_instantly(m, &mut events);
        m.outbox.append(&mut events);
    }
}
/// `resetLastPoseChangeTickToFullStand`: standing at once, with no sound and
/// no game event (a spawn or a loaded pose tick, not `standUpInstantly`).
pub fn reset_pose_to_full_stand(m: &mut Mob) {
    m.extra.camel_sitting = false;
    m.extra.egg_time = (i64::from(m.age) - STAND_UP - 1) as i32;
}
/// `Entity.gameEvent(GameEvent.ENTITY_ACTION)` at the camel, silent or not.
fn entity_action(m: &Mob, events: &mut Vec<MobEvent>) {
    events.push(MobEvent::GameEvent {
        event: "minecraft:entity_action",
        at: [m.position.x, m.position.y, m.position.z],
        source: m.id,
        state: horizon_world::registry::BlockStateId(0),
    });
}
/// `is_camel`: camels and camel husks (`CamelHusk extends Camel`).
pub fn is_camel(s: super::Species) -> bool {
    matches!(s, super::Species::Camel | super::Species::CamelHusk)
}
/// `CamelHusk.interact`: a click on a husk sets `PersistenceRequired` before
/// the hand does anything, so one that took a saddle, food or a lead stays
/// past the monster category's 128 blocks (`Mob.checkDespawn`).
pub fn keep_on_interact(m: &mut Mob) {
    if m.species() == super::Species::CamelHusk {
        m.persistent = true;
    }
}
/// The sit, stand, dash ready, dash and eat sounds (`CamelHusk` overrides each).
pub fn voice(m: &Mob, which: usize) -> &'static str {
    let husk = m.species() == super::Species::CamelHusk;
    match (which, husk) {
        (0, false) => "entity.camel.sit",
        (0, true) => "entity.camel_husk.sit",
        (1, false) => "entity.camel.stand",
        (1, true) => "entity.camel_husk.stand",
        (2, false) => "entity.camel.dash_ready",
        (2, true) => "entity.camel_husk.dash_ready",
        (3, false) => "entity.camel.dash",
        (3, true) => "entity.camel_husk.dash",
        (_, false) => "entity.camel.eat",
        (_, true) => "entity.camel_husk.eat",
    }
}
/// `Entity.playSound`: a silent camel makes none (its game events still post).
fn sound(m: &Mob, name: &'static str, events: &mut Vec<MobEvent>) {
    if m.silent {
        return;
    }
    events.push(MobEvent::Sound(
        name,
        [m.position.x, m.position.y, m.position.z],
        1.0,
        1.0,
    ));
}
/// `CamelAi.CamelPanic`: standing up at once to flee.
#[derive(Clone, Debug)]
struct CamelPanic(AnimalPanic);
impl Goal for CamelPanic {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // CamelHusk.isMobControlled: not with a mob on its back either.
        m.rider.is_none()
            && !(m.species() == super::Species::CamelHusk && m.extra.rider.is_some())
            && self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        stand_up_instantly(m, cx.events);
        self.0.start(m, cx);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
}
/// `CamelAi.RandomSitting`: after 20 seconds in a pose, sit or stand.
#[derive(Clone, Debug)]
struct RandomSitting;
impl Goal for RandomSitting {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `CamelAi.RandomSitting` checkExtraStartConditions: not leashed, no
        // controlling passenger (a driver on a saddled camel, or a mob on its
        // back: `Camel.hasControllingPassenger`), and room for the pose it
        // would take (`Camel.canCamelChangePose`). A player on an unsaddled
        // camel is only a passenger, so it kneels under them.
        !m.fluids.in_water
            && pose_time(m) >= 400
            && m.extra.leash.is_none()
            && m.on_ground
            && !super::equine::controlled(m)
            && !super::riders::mob_controlled(m, cx.w)
            && can_change_pose(m, cx.w)
            && m.random.next_int_bound(4).unwrap_or(1) == 0
    }
    fn can_continue(&mut self, _m: &mut Mob, _cx: &mut Cx) -> bool {
        false
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if sitting(m) {
            stand_up(m, cx.events);
        } else if !super::goals::should_panic(m) {
            sit_down(m, cx.events);
            m.ai.nav.stop();
        }
    }
}
/// `Mob.clampHeadRotationToBody` with `Camel.getMaxHeadYRot` (30 degrees):
/// the head turns no further around than that from the body.
fn clamp_head(m: &mut Mob) {
    m.head_yaw = super::control::rotate_if_necessary(m.head_yaw, m.body_yaw, 30.0);
}
/// `Camel.tick`: the dash clock, water stands it up; keyframe states. The
/// move that stops a sitting camel lives in `Mob::travel` (`Camel.travel`).
pub fn ai_step(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if m.extra.flag2
        && m.extra.anim_ticks < 50
        && (m.on_ground || m.fluids.in_water || m.fluids.in_lava || m.extra.mount.is_some())
    {
        m.extra.flag2 = false;
    }
    if m.extra.anim_ticks > 0 {
        m.extra.anim_ticks -= 1;
        if m.extra.anim_ticks == 0 {
            sound(m, voice(m, 2), events);
        }
    }
    if refuse_to_move(m) {
        clamp_head(m);
    }
    if sitting(m) && m.fluids.in_water {
        stand_up_instantly(m, events);
    }
    animation_states(m, pose_time(m), sitting(m), false);
}
/// `Camel.tick` on a client that is not the server: the dash cooldown, which
/// the dash flag starts, and the keyframe states from the synced pose tick.
pub fn client_tick(m: &mut Mob, game_time: i64) {
    if m.extra.anim_ticks > 0 {
        m.extra.anim_ticks -= 1;
    }
    let (pose_time, sitting) = client_pose(m, game_time);
    m.extra.camel_sitting = sitting;
    m.extra.egg_time = (i64::from(m.age) - pose_time) as i32;
    animation_states(m, pose_time, sitting, true);
    if refuse_to_move(m) {
        clamp_head(m);
    }
}
/// `Camel.onSyncedDataUpdated(DASH)`: a dash starts the cooldown unless it
/// runs. Not on the first tick.
pub fn set_dashing(m: &mut Mob, dashing: bool) {
    if m.age > 0 && m.extra.anim_ticks == 0 {
        m.extra.anim_ticks = DASH_COOLDOWN;
    }
    m.extra.flag2 = dashing;
}
/// `Camel.setupAnimationStates` for a pose time and whether it sits.
/// `client` is vanilla's `level().isClientSide()` gate on the idle timeout
/// draw: only a client copy draws it from its entity random, so the server
/// copy resets the timer from a throwaway random instead of advancing the
/// entity random stream every 80 to 120 ticks.
fn animation_states(m: &mut Mob, pose_time: i64, sitting: bool, client: bool) {
    let age = m.age as f32;
    if m.extra.ints[0] <= 0 {
        m.extra.ints[0] = if client {
            m.random.next_int_bound(40).unwrap_or(0) + 80
        } else {
            let mut r = LegacyRandom::new(i64::from(m.id) ^ i64::from(m.age));
            r.next_int_bound(40).unwrap_or(0) + 80
        };
        m.anim.states[3].start(age);
    } else {
        m.extra.ints[0] -= 1;
    }
    // isCamelVisuallySitting: (poseTime < 0) != sitting.
    let visually_sitting = (pose_time < 0) != sitting;
    let sitting_down = sitting && (0..SIT_DOWN).contains(&pose_time);
    let transition = (0..if sitting { SIT_DOWN } else { STAND_UP }).contains(&pose_time);
    let dashing = m.extra.flag2;
    let st = &mut m.anim.states;
    if visually_sitting {
        st[2].stop();
        st[4].stop();
        if sitting_down {
            st[0].start_if_stopped(age);
            st[1].stop();
        } else {
            st[0].stop();
            st[1].start_if_stopped(age);
        }
    } else {
        st[0].stop();
        st[1].stop();
        st[4].animate_when(dashing, age);
        st[2].animate_when(transition, age);
    }
}
/// `Camel.executeRidersJump`: the dash along the look, once cooled down. Returns whether the
/// jump is used up: it is, by a dash or when the camel cannot dash at all (cooling down,
/// refusing to move: `onPlayerJump` would not have taken it); it waits while the camel is off
/// the ground (`AbstractHorse.tickRidden` runs a pending jump when it lands).
pub fn dash(
    m: &mut Mob,
    context: &LoopContext,
    amount: f32,
    events: &mut Vec<MobEvent>,
    w: Option<&MobWorld>,
) -> bool {
    if m.extra.anim_ticks > 0 || refuse_to_move(m) {
        return true;
    }
    if !m.on_ground {
        return false;
    }
    let jump_factor = super::equine::block_jump_factor(m, w);
    let speed_factor = super::equine::block_speed_factor(m, w);
    let yaw = m.yaw.to_radians();
    let (dx, dz) = (f64::from(-yaw.msin()), f64::from(yaw.mcos()));
    let speed = m.movement_speed();
    // 22.2222F * amount is a float in vanilla, then times the double speed
    // and the block's speed factor (honey and soul sand: 0.4).
    let k = f64::from(22.2222_f32 * amount) * speed * f64::from(speed_factor);
    m.velocity.x += dx * k;
    m.velocity.z += dz * k;
    // 1.4285F * amount * getJumpPower(): the camel's own jump strength, the
    // block's jump factor and Jump Boost, not a hard-coded 0.42.
    let jump_power = m.jump_power_with_factor(1.0, jump_factor);
    // Vanilla widens jumpMomentum to double before the final multiplication.
    m.velocity.y += f64::from(1.4285_f32 * amount) * f64::from(jump_power);
    m.extra.anim_ticks = DASH_COOLDOWN;
    m.extra.flag2 = true;
    crate::motion::fire_living_jump(context, m.id, &m.kind.id, m.velocity);
    sound(m, voice(m, 3), events);
    true
}
/// `CamelModel.setupAnim`.
pub fn anim(
    m: &Mob,
    s: &State,
    p: &mut Poses,
    animations: &HashMap<String, super::keyframes::Animation>,
) {
    let mut y = s.y_rot.clamp(-30.0, 30.0);
    let mut x = s.x_rot.clamp(-25.0, 45.0);
    let cooldown = (m.extra.anim_ticks as f32 - s.partial).max(0.0);
    if cooldown > 0.0 {
        x = (x + 45.0 * cooldown / 55.0).clamp(-25.0, 70.0);
    }
    y = y.to_radians();
    p.yrot("head", y);
    p.xrot("head", x.to_radians());
    let prefix = if m.is_baby() {
        "CamelBabyAnimation.CAMEL_BABY_"
    } else {
        "CamelAnimation.CAMEL_"
    };
    let get = |n: &str| animations.get(&format!("{prefix}{n}"));
    if let Some(walk) = get("WALK") {
        walk.apply_walk(s.pos, s.speed, 2.0, 2.5, p);
    }
    let age = s.age;
    for (state, name) in [
        (&m.anim.states[0], "SIT"),
        (&m.anim.states[1], "SIT_POSE"),
        (&m.anim.states[2], "STANDUP"),
        (&m.anim.states[3], "IDLE"),
        (&m.anim.states[4], "DASH"),
    ] {
        if let (Some(ms), Some(a)) = (state.millis(age), get(name)) {
            a.apply(ms, 1.0, p);
        }
    }
}

#[cfg(test)]
#[path = "camel_husk_tests.rs"]
mod camel_husk_tests;

#[cfg(test)]
mod camel_pose_tests;

#[cfg(test)]
#[path = "camel_tempt_tests.rs"]
mod camel_tempt_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::{Anim, Brain, Damage, DamageKind, Flags, MobType, Part, Species};
    use crate::mobs::{leash::Holder, world::with_test_world};
    use horizon_core::geometry::Vec3;
    use serde_json::json;
    use std::sync::Arc;

    /// `Camel.getPassengerAttachmentPoint`: the second of two passengers sits
    /// 0.7 behind the middle, 0.5 ahead for the driver, 0.2 more for an animal.
    #[test]
    #[ignore = "daily"]
    fn the_second_passenger_sits_behind() {
        assert!(
            with_test_world(&[], |_, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:camel_husk"].clone());
                let m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                assert_eq!(passenger_attachment_at(&m, 0, 2, false)[2], 0.5);
                assert!((passenger_attachment_at(&m, 1, 2, false)[2] + 0.7).abs() < 1e-6);
                assert!((passenger_attachment_at(&m, 1, 2, true)[2] + 0.5).abs() < 1e-6);
                assert!((passenger_attachment_at(&m, 0, 2, true)[2] - 0.7).abs() < 1e-6);
                assert_eq!(passenger_attachment_at(&m, 0, 1, true)[2], 0.5);
            }),
            "vanilla data is missing"
        );
    }

    /// `CamelAi.RandomSitting.checkExtraStartConditions`: a camel sits down
    /// only with no controlling passenger and no lead. A husk on its back
    /// controls it (`Mob.getControllingPassenger`), a slime does not
    /// (`#non_controlling_rider`), so a camel carrying a husk never sits
    /// with it floating above (#3199).
    #[test]
    #[ignore = "daily"]
    fn a_camel_with_a_husk_on_its_back_never_sits_down() {
        // Whether the goal starts in 64 tries (each passes 1 in 4).
        let sits = |rider: Option<&str>, leashed: bool| {
            let mut seen = Vec::new();
            let mut camel = None;
            assert!(
                with_test_world(&[], |_, types| {
                    let mob = |id: u32, name: &str| {
                        let kind = std::sync::Arc::new(types.types[name].clone());
                        Mob::new(id, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
                    };
                    let mut m = mob(1, "minecraft:camel");
                    if let Some(name) = rider {
                        let mut r = mob(2, name);
                        r.extra.mount = Some(m.id);
                        m.extra.rider = Some(r.id);
                        seen.push(r.seen(None, &crate::items::Items::empty()));
                    }
                    if leashed {
                        m.extra.leash = Some(Holder::Mob(3));
                    }
                    camel = Some(m);
                }),
                "vanilla data is missing"
            );
            let mut m = camel?;
            m.age = 1000;
            m.extra.egg_time = 0;
            m.on_ground = true;
            let mut started = false;
            assert!(
                with_test_world(&seen, |w, _| {
                    let mut test_level = crate::health::TestLevel::new(0);
                    let level = &mut test_level.level();
                    let mut events = Vec::new();
                    let mut cx = Cx {
                        w,
                        level,
                        events: &mut events,
                    };
                    started = (0..64).any(|_| RandomSitting.can_use(&mut m, &mut cx));
                }),
                "vanilla data is missing"
            );
            Some(started)
        };
        let Some(alone) = sits(None, false) else {
            return;
        };
        assert!(alone, "a camel with nothing on its back sits down");
        assert_eq!(sits(Some("minecraft:husk"), false), Some(false));
        assert_eq!(sits(Some("minecraft:slime"), false), Some(true));
        assert_eq!(sits(None, true), Some(false), "a leashed camel");
    }

    fn camel() -> Mob {
        let model = Arc::new(Part::parse("root", &json!({"children": {"head": {}}})));
        let kind = Arc::new(MobType {
            shadow: None,
            id: "minecraft:camel".into(),
            species: Species::Camel,
            width: 1.7,
            height: 2.375,
            eye_height: 2.275,
            category: "creature".into(),
            max_health: 32.0,
            speed: 0.09,
            flying_speed: 0.4,
            attack_damage: 0.0,
            attack_knockback: 0.0,
            follow_range: 16.0,
            step_height: 1.5,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            spawn_reinforcements: 0.0,
            attributes: Arc::default(),
            item_stack_limits: Default::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.45,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 120,
            flags: Flags {
                animal: true,
                ..Default::default()
            },
            model,
            layers: Default::default(),
            texture: String::new(),
            brain: Brain::Passive,
            anim: Anim::Camel,
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: Arc::default(),
            tempt: Arc::default(),
            passenger_attachments: Vec::new(),
        });
        Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0)
    }
    fn types(m: &Mob) -> HashMap<String, Arc<super::super::MobType>> {
        HashMap::from([(m.kind.id.clone(), m.kind.clone())])
    }

    #[test]
    fn a_fresh_camel_can_move_at_once() {
        // Camel.finalizeSpawn: resetLastPoseChangeTickToFullStand, also at
        // age 0, and with no game event of its own.
        let mut m = camel();
        register(&mut m);
        assert_eq!(m.age, 0);
        assert!(!sitting(&m));
        assert!(!refuse_to_move(&m));
        assert!(m.outbox.is_empty(), "a spawn is not an entity action");
        stand_up_instantly(&mut m, &mut Vec::new());
        assert!(!refuse_to_move(&m));
    }

    /// `Camel.tick`: the dash ends once the cooldown drops under 50 while
    /// the camel is on the ground, in liquid (water or lava), or a passenger
    /// of another vehicle; airborne and dry it runs on.
    #[test]
    fn the_dash_ends_in_liquid_or_as_a_passenger() {
        let mut m = camel();
        let dash = |m: &mut Mob| {
            m.extra.flag2 = true;
            m.extra.anim_ticks = 49;
            ai_step(m, &mut Vec::new());
            m.extra.flag2
        };
        assert!(dash(&mut m), "airborne and dry, the dash runs on");
        m.fluids.in_lava = true;
        assert!(!dash(&mut m), "in lava the dash ends");
        m.fluids.in_lava = false;
        m.fluids.in_water = true;
        assert!(!dash(&mut m), "in water the dash ends");
        m.fluids.in_water = false;
        m.extra.mount = Some(9);
        assert!(!dash(&mut m), "as a passenger the dash ends");
        m.extra.mount = None;
        m.extra.flag2 = true;
        m.extra.anim_ticks = 50;
        m.fluids.in_lava = true;
        ai_step(&mut m, &mut Vec::new());
        assert!(m.extra.flag2, "at 50 the dash has not run down yet");
    }

    /// `Camel.tick` with `refuseToMove`: the head is clamped to the body's
    /// ±30 degrees (`Camel.getMaxHeadYRot`) while sitting, and a standing
    /// camel's head is left alone.
    #[test]
    fn a_sitting_camels_head_stays_within_thirty_degrees_of_its_body() {
        let mut m = camel();
        m.extra.camel_sitting = true;
        m.body_yaw = 0.0;
        m.head_yaw = 80.0;
        ai_step(&mut m, &mut Vec::new());
        assert_eq!(m.head_yaw, 30.0);
        m.head_yaw = -80.0;
        ai_step(&mut m, &mut Vec::new());
        assert_eq!(m.head_yaw, -30.0);
        m.extra.camel_sitting = false;
        m.extra.egg_time = (i64::from(m.age) - 100) as i32;
        m.head_yaw = 80.0;
        ai_step(&mut m, &mut Vec::new());
        assert_eq!(m.head_yaw, 80.0, "standing, the head is free");
    }

    /// `Camel.tick` runs `setupAnimationStates` only on a client
    /// (`level().isClientSide()`): the server copy resets the idle timer
    /// without drawing its entity random, the client copy draws as vanilla.
    #[test]
    fn only_a_client_camel_draws_for_its_idle_animation() {
        let mut m = camel();
        m.extra.ints[0] = 0;
        let mut expected = m.random.clone();
        ai_step(&mut m, &mut Vec::new());
        assert_eq!(m.random.next_int(), expected.next_int(), "server: no draw");
        assert!((80..120).contains(&m.extra.ints[0]), "{}", m.extra.ints[0]);
        assert!(m.anim.states[3].started.is_some(), "the idle pose starts");

        m.extra.ints[0] = 0;
        let mut expected = m.random.clone();
        client_tick(&mut m, 1000);
        expected.next_int_bound(40).unwrap();
        assert_eq!(
            m.random.next_int(),
            expected.next_int(),
            "client: one nextInt(40) draw"
        );
        assert!((80..120).contains(&m.extra.ints[0]), "{}", m.extra.ints[0]);
    }

    #[test]
    fn sitting_and_standing_up_take_their_transition_time() {
        let mut m = camel();
        register(&mut m);
        m.age = 100;
        let mut events = Vec::new();
        sit_down(&mut m, &mut events);
        assert!(sitting(&m) && refuse_to_move(&m));
        assert_eq!(pose_time(&m), 0);
        m.age += 40;
        assert!(sitting(&m) && refuse_to_move(&m));
        stand_up(&mut m, &mut events);
        assert!(!sitting(&m) && refuse_to_move(&m));
        m.age += 52;
        assert!(!refuse_to_move(&m));
    }

    /// `Camel.sitDown`, `standUp` and `standUpInstantly` each post
    /// `GameEvent.ENTITY_ACTION` at the camel — for sculk sensors and wardens,
    /// silent or not — and none of them posts one when the pose stays put.
    #[test]
    fn sitting_and_standing_post_entity_action() {
        let actions = |events: &[MobEvent]| -> Vec<[f64; 3]> {
            events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::GameEvent {
                        event, at, source, ..
                    } if *event == "minecraft:entity_action" && *source == 1 => Some(*at),
                    _ => None,
                })
                .collect()
        };
        let mut m = camel();
        register(&mut m);
        m.position = Vec3::new(1.5, 64.0, 2.5);
        m.age = 100;
        m.silent = true;
        let at = [1.5, 64.0, 2.5];
        let mut events = Vec::new();
        sit_down(&mut m, &mut events);
        assert_eq!(actions(&events), vec![at], "sitting down");
        events.clear();
        sit_down(&mut m, &mut events);
        assert!(actions(&events).is_empty(), "already sitting down");
        m.age += SIT_DOWN as u32;
        events.clear();
        stand_up(&mut m, &mut events);
        assert_eq!(actions(&events), vec![at], "standing up");
        events.clear();
        stand_up(&mut m, &mut events);
        assert!(actions(&events).is_empty(), "already standing");
        stand_up_instantly(&mut m, &mut events);
        assert_eq!(actions(&events), vec![at], "up at once");
    }

    /// `Entity.playSound` skips a silent entity: a `Silent` camel sits and
    /// stands without `entity.camel.sit` or `entity.camel.stand`.
    #[test]
    fn a_silent_camel_sits_and_stands_without_a_sound() {
        let sounds = |events: &[MobEvent]| {
            events
                .iter()
                .filter(|e| matches!(e, MobEvent::Sound(..)))
                .count()
        };
        let mut m = camel();
        m.age = 100;
        let mut events = Vec::new();
        sit_down(&mut m, &mut events);
        assert_eq!(sounds(&events), 1, "a camel that is not silent sits aloud");
        m.age += SIT_DOWN as u32;
        stand_up(&mut m, &mut events);
        m.silent = true;
        m.age += 100;
        events.clear();
        sit_down(&mut m, &mut events);
        m.age += SIT_DOWN as u32;
        stand_up(&mut m, &mut events);
        assert_eq!(sounds(&events), 0, "{events:?}");
    }

    /// `Camel.actuallyHurt` stands the camel up before the damage, so no hit
    /// leaves it kneeling and getting up for the next 52 ticks.
    #[test]
    fn a_hurt_camel_stands_up_at_once() {
        let mut m = camel();
        m.age = 600;
        let mut events = Vec::new();
        sit_down(&mut m, &mut events);
        m.age += SIT_DOWN as u32;
        assert!(sitting(&m), "sitting still");
        m.outbox.clear();
        assert!(m.damage(
            &mut crate::health::TestLevel::new(0).level(),
            1.0,
            Damage::of(DamageKind::Generic)
        ));
        assert!(!sitting(&m), "the hit stands it up");
        assert!(!refuse_to_move(&m), "at once, not over 52 ticks");
        assert!(
            m.outbox.iter().any(|e| matches!(e,
                MobEvent::GameEvent { event, source: 1, .. }
                    if *event == "minecraft:entity_action")),
            "the stand posts entity_action: {:?}",
            m.outbox
        );
    }

    /// `Camel.tickRidden`: forward input stands a sitting camel up only when
    /// it is not in a pose transition (`isInPoseTransition`).
    #[test]
    fn forward_input_waits_out_the_sit_down_animation() {
        let mut m = camel();
        m.age = 100;
        m.rider = Some(crate::mobs::equine::Rider {
            forward: 1.0,
            ..Default::default()
        });
        let mut events = Vec::new();
        sit_down(&mut m, &mut events);
        assert!(sitting(&m) && in_transition(&m));
        m.outbox.clear();
        crate::mobs::equine::ridden_step(
            &mut m,
            crate::test_resources::server_loop_context(),
            None,
        );
        assert!(sitting(&m), "the input does not stand it up mid-animation");
        assert!(m.outbox.is_empty(), "and plays no stand sound");
        // On its belly: the same input stands it up.
        m.age += SIT_DOWN as u32;
        assert!(!in_transition(&m));
        crate::mobs::equine::ridden_step(
            &mut m,
            crate::test_resources::server_loop_context(),
            None,
        );
        assert!(!sitting(&m), "forward stands it up");
        assert!(in_transition(&m), "over the 52 ticks it takes to get up");
        assert!(!m.outbox.is_empty(), "the server plays the sound");
        // The rider's client copy stands up as well, and leaves the sound to the server.
        m.extra.camel_sitting = true;
        m.age += SIT_DOWN as u32;
        m.extra.egg_time = 0;
        m.extra.client_side = true;
        m.outbox.clear();
        crate::mobs::equine::ridden_step(
            &mut m,
            crate::test_resources::server_loop_context(),
            None,
        );
        assert!(!sitting(&m), "the client copy stands up too");
        assert!(m.outbox.is_empty(), "no sound: {:?}", m.outbox);
    }

    /// `CamelAi`'s brain `RandomLookAround(UniformInt.of(150, 250), 30.0F,
    /// 0.0F, 0.0F)`: a new look every 150 to 250 ticks, at most 30 degrees
    /// off the body's yaw, held by `LookAtTargetSink` for 45 to 90 ticks.
    #[test]
    fn the_look_around_waits_150_to_250_ticks_and_stays_near_the_body() {
        let mut m = camel();
        m.yaw = 40.0;
        m.body_yaw = 40.0;
        m.head_yaw = 40.0;
        let mut looks: Vec<(i64, f32)> = Vec::new();
        let mut wanted = m.ai.look.wanted;
        let ran = with_test_world(&[], |w, _| {
            let mut test_level = crate::health::TestLevel::new(7);
            let mut level = test_level.level();
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut level,
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            for tick in 0..1000 {
                m.age += 1;
                // Mob.serverAiStep's cadence: the selector runs every other
                // tick, the goals that want every tick run on both.
                let id_based = i64::from(m.age) + i64::from(m.id);
                if id_based % 2 != 0 && m.age > 1 {
                    goals.tick_running(&mut m, &mut cx, false);
                } else {
                    goals.tick(&mut m, &mut cx);
                }
                if m.ai.look.wanted != wanted {
                    wanted = m.ai.look.wanted;
                    let (dx, dz) = (wanted[0] - m.position.x, wanted[2] - m.position.z);
                    let yaw = horizon_core::geometry::trig::atan2_degrees(dz, dx) - 90.0;
                    looks.push((tick, crate::mobs::living::wrap(yaw - m.body_yaw)));
                }
            }
            m.ai.goals = goals;
        });
        if !ran {
            return;
        }
        assert!(looks.len() >= 4, "a look every 150 to 250 ticks: {looks:?}");
        for pair in looks.windows(2) {
            let gap = pair[1].0 - pair[0].0;
            assert!(
                (150..=252).contains(&gap),
                "looks {gap} ticks apart: {looks:?}"
            );
        }
        for (tick, off) in &looks {
            assert!(
                off.abs() <= 30.0,
                "the look at tick {tick} is {off} degrees off the body"
            );
        }
    }

    /// `RandomLookAround` starts only while `LOOK_TARGET` is absent: a
    /// tempting player (`Tempt`, `LookAtPlayer`: a higher `LOOK` goal) keeps
    /// the head on them, held look or not, while `GAZE_COOLDOWN_TICKS` still
    /// runs out, so the next look comes as soon as they are gone.
    #[test]
    fn the_look_around_gives_way_to_a_higher_look() {
        use crate::mobs::goals::{BrainLookAround, GoalSelector, LOOK};
        use std::sync::atomic::{AtomicBool, Ordering};
        const PLAYER: [f64; 3] = [9.0, 66.0, 9.0];
        /// A tempting player: `LOOK` at priority 3, while `on`.
        #[derive(Clone, Debug)]
        struct Tempting(Arc<AtomicBool>);
        impl Goal for Tempting {
            goal_clone!();
            fn flags(&self) -> u8 {
                LOOK
            }
            fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
                self.0.load(Ordering::Relaxed)
            }
            fn every_tick(&self) -> bool {
                true
            }
            fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
                m.look_at(PLAYER);
            }
        }
        let on = Arc::new(AtomicBool::new(false));
        let mut goals = GoalSelector::default();
        goals.add(3, Tempting(on.clone()));
        goals.add(7, BrainLookAround::new((150, 250), 30.0, 0.0, 0.0));
        let mut m = camel();
        let start = m.ai.look.wanted;
        // (tick, wanted) after each tick.
        let mut seen: Vec<(u32, [f64; 3])> = Vec::new();
        let ran = with_test_world(&[], |w, _| {
            let mut test_level = crate::health::TestLevel::new(7);
            let mut level = test_level.level();
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut level,
                events: &mut events,
            };
            for tick in 1..=400u32 {
                // The player turns up after the first look, and leaves once
                // its cooldown (at most 251 ticks) is long over.
                on.store((20..300).contains(&tick), Ordering::Relaxed);
                m.age = tick;
                if (i64::from(m.age) + i64::from(m.id)) % 2 != 0 && m.age > 1 {
                    goals.tick_running(&mut m, &mut cx, false);
                } else {
                    goals.tick(&mut m, &mut cx);
                }
                seen.push((tick, m.ai.look.wanted));
            }
        });
        if !ran {
            return;
        }
        let first = seen
            .iter()
            .find(|(_, w)| *w != start)
            .expect("a first look");
        assert!(first.0 < 20, "the first look comes at once: {first:?}");
        for (tick, wanted) in &seen[21..299] {
            assert_eq!(*wanted, PLAYER, "tick {tick}: the head stays on the player");
        }
        let next = seen[299..]
            .iter()
            .find(|(_, w)| *w != PLAYER)
            .expect("a look after the player leaves");
        assert!(
            next.0 <= 301,
            "the cooldown ran out meanwhile: the next look at once, not at {}",
            next.0
        );
    }

    #[test]
    fn last_pose_tick_is_a_time_not_a_sign() {
        let mut m = camel();
        register(&mut m);
        m.age = 30;
        // Stood up at game time 1000; now 1030.
        m.extra.egg_time = 0;
        assert_eq!(synced_pose_tick(&m, 1030), 1000);
        m.extra.camel_sitting = true;
        assert_eq!(synced_pose_tick(&m, 1030), -1000);
    }

    #[test]
    fn a_loaded_camel_keeps_its_pose_time() {
        let mut m = camel();
        register(&mut m);
        let types = types(&m);
        let load = |tick: i64, now: i64| {
            let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
                "{{id:\"minecraft:camel\",Pos:[0.0d,0.0d,0.0d],LastPoseTick:{tick}L}}"
            ))
            .unwrap();
            let mut m = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
            finish_load(&mut m, now);
            m
        };
        // Standing for a long time: free to move at once.
        let m = load(1000, 5000);
        assert!(!sitting(&m) && !refuse_to_move(&m));
        // Stood up 5 ticks ago: still getting up.
        let m = load(1000, 1005);
        assert!(!sitting(&m) && refuse_to_move(&m));
        assert_eq!(pose_time(&m), 5);
        // Sat 5 ticks ago: pose time 5, not 401.
        let m = load(-1000, 1005);
        assert!(sitting(&m));
        assert_eq!(pose_time(&m), 5);
        // No tag: standing.
        let (tag, _) =
            horizon_core::nbt::parse_snbt("{id:\"minecraft:camel\",Pos:[0.0d,0.0d,0.0d]}").unwrap();
        let mut m = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
        finish_load(&mut m, 5000);
        assert!(!refuse_to_move(&m));
    }

    /// A loaded camel that has not ticked yet saves the game time it was
    /// loaded with, however much game time passes (`Camel.addAdditionalSaveData`
    /// writes the synced value unchanged).
    #[test]
    fn a_camel_that_does_not_tick_saves_its_loaded_pose_tick() {
        let mut m = camel();
        register(&mut m);
        let types = types(&m);
        for tick in [200, -200, 0] {
            let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
                "{{id:\"minecraft:camel\",Pos:[0.0d,0.0d,0.0d],LastPoseTick:{tick}L}}"
            ))
            .unwrap();
            let mut m = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
            finish_load(&mut m, 5000);
            for now in [5000, 5007, 6000] {
                assert_eq!(synced_pose_tick(&m, now), tick, "{tick} at {now}");
            }
            // Ticking keeps it: age and game time advance together.
            tick_age(&mut m, 5001);
            assert_eq!(synced_pose_tick(&m, 5001), tick);
        }
    }

    /// `Camel.canMate`: both sides answer `AbstractHorse.canParent` — not a
    /// vehicle or a passenger and at full health (a camel's `isTamed` is
    /// always true, so only those two can fail). A hurt or ridden camel must
    /// not start breeding even while it is in love.
    #[test]
    #[ignore = "daily"]
    fn a_wounded_or_ridden_camel_does_not_breed() {
        let mut pair = None;
        let ran = with_test_world(&[], |_, types| {
            let kind = Arc::new(types.types["minecraft:camel"].clone());
            let make = |id: u32, x: f64| {
                let mut m = Mob::new(id, kind.clone(), Vec3::new(x, 64.0, 0.5), 0.0);
                register(&mut m);
                m.extra.in_love = 600;
                m.on_ground = true;
                m
            };
            pair = Some((make(1, 0.5), make(2, 2.5)));
        });
        assert!(ran, "vanilla data is missing");
        let Some((mut a, b)) = pair else {
            return;
        };
        let partner = b.seen(None, &crate::items::Items::empty());
        let mut events = Vec::new();
        let mut fixture = crate::health::TestLevel::new(0);
        let ran = with_test_world(&[partner], |w, _| {
            let mut cx = Cx {
                w,
                level: &mut fixture.level(),
                events: &mut events,
            };
            let mut breed = Breed::new(1.0);
            assert!(
                breed.can_use(&mut a, &mut cx),
                "two healthy camels should breed"
            );
            let max = a.attrs.max_health;
            a.health = max - 1.0;
            assert!(
                !breed.can_use(&mut a, &mut cx),
                "a wounded camel should not breed"
            );
            a.health = max;
            a.extra.rider = Some(3);
            assert!(
                !breed.can_use(&mut a, &mut cx),
                "a ridden camel should not breed"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `SetWalkTargetFromLookTarget.create(2.0, 3)` under
    /// `triggerIf(!refuseToMove, …)`: a standing camel walks toward the
    /// player it looks at (within 6) while farther than 3 away, a sitting
    /// one never starts, and sitting down mid-approach stops it.
    #[test]
    #[ignore = "daily"]
    fn a_camel_walks_toward_the_player_it_looks_at_when_not_sitting() {
        fn build(
            world: &mut crate::world::World,
            registry: &horizon_world::registry::BlockRegistry,
        ) {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -4..4 {
                for cz in -4..4 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -16..16 {
                for z in -16..16 {
                    world.set(x, -1, z, stone).unwrap();
                }
            }
        }
        let ran = crate::mobs::world::with_built_test_world(&[], build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let scenario = |player_x: f64| {
                let mut w = w.clone();
                w.player = Some(crate::mobs::world::test_player(Vec3::new(
                    player_x, 0.0, 0.5,
                )));
                w
            };
            let camel_at = |sitting: bool| {
                let mut m = camel();
                m.position = Vec3::new(0.5, 0.0, 0.5);
                m.on_ground = true;
                m.extra.camel_sitting = sitting;
                m
            };
            // Standing camel, player 5 blocks away: the walk starts at 2.0,
            // and sitting down mid-approach stops it.
            let w = scenario(5.5);
            let mut m = camel_at(false);
            let mut cx = Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            m.ai.look.wanted = [5.5, 1.62, 0.5];
            m.ai.look.cooldown = 2;
            let mut goal = WalkToLookTarget { target_block: None };
            assert!(goal.can_use(&mut m, &mut cx), "a player 5 blocks away");
            goal.start(&mut m, &mut cx);
            assert_eq!(m.ai.nav.speed_modifier, 2.0, "walks at 2.0");
            m.extra.camel_sitting = true;
            assert!(
                !goal.can_continue(&mut m, &mut cx),
                "sitting down stops the approach"
            );
            m.extra.camel_sitting = false;
            assert!(
                goal.can_continue(&mut m, &mut cx),
                "still approaching from 5"
            );
            // The player sidesteps: the walk re-targets to its new block
            // instead of finishing the route to the old one.
            let mut w2 = w.clone();
            w2.player = Some(crate::mobs::world::test_player(Vec3::new(0.5, 0.0, 5.5)));
            m.ai.look.wanted = [0.5, 1.62, 5.5];
            m.ai.look.cooldown = 2;
            let mut cx = Cx {
                w: &w2,
                level: &mut test_level.level(),
                events: &mut events,
            };
            goal.tick(&mut m, &mut cx);
            assert_eq!(
                m.ai.nav.path.as_ref().map(|path| path.target),
                Some([0, 0, 5]),
                "the walk follows the player to its new block"
            );
            // Looking at a random point instead: no walk starts, though the
            // player is visible 5 blocks away.
            let mut m = camel_at(false);
            m.ai.look.wanted = [1.5, 1.62, 0.5];
            m.ai.look.cooldown = 2;
            let mut goal = WalkToLookTarget { target_block: None };
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "the look target is a random point, not the player"
            );
            // An expired look (coordinates left behind, cooldown run out)
            // does not count either.
            let mut m = camel_at(false);
            m.ai.look.wanted = [0.5, 1.62, 5.5];
            m.ai.look.cooldown = 0;
            let mut goal = WalkToLookTarget { target_block: None };
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "the look at the player has expired"
            );
            // Sitting camel, player within 3, or past the look range: no walk.
            let mut sitting_camel = camel_at(true);
            let mut goal = WalkToLookTarget { target_block: None };
            assert!(
                !goal.can_use(&mut sitting_camel, &mut cx),
                "a sitting camel refuses to move"
            );
            for player_x in [2.5, 3.6, 20.5] {
                let w = scenario(player_x);
                let mut m = camel_at(false);
                m.ai.look.wanted = [player_x, 1.62, 0.5];
                m.ai.look.cooldown = 2;
                let mut cx = Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = WalkToLookTarget { target_block: None };
                assert!(!goal.can_use(&mut m, &mut cx), "player at {player_x}");
            }
            // Through the selector, with no manual look point: LookAtPlayer
            // acquires the player on its own, the walk starts, and a gradual
            // sidestep re-targets instead of stopping the walk.
            let mut w = scenario(5.5);
            let mut m = camel_at(false);
            let mut goals = crate::mobs::goals::GoalSelector::default();
            goals.add(5, WalkToLookTarget { target_block: None });
            goals.add(6, LookAtPlayer::new(6.0));
            m.ai.goals = goals;
            let mut goals = std::mem::take(&mut m.ai.goals);
            for _ in 0..400 {
                let mut cx = Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                goals.tick(&mut m, &mut cx);
                if goals.is_running("WalkToLookTarget") {
                    break;
                }
            }
            assert!(
                goals.is_running("WalkToLookTarget"),
                "the look goal acquired the player"
            );
            for i in 1..=20 {
                w.player = Some(crate::mobs::world::test_player(Vec3::new(
                    5.5 - 0.1 * f64::from(i),
                    0.0,
                    0.5 + 0.1 * f64::from(i),
                )));
                let mut cx = Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                goals.tick(&mut m, &mut cx);
            }
            assert!(
                goals.is_running("WalkToLookTarget"),
                "the walk survives the sidestep"
            );
            assert_eq!(
                m.ai.nav.path.as_ref().map(|path| path.target),
                Some([3, 0, 2]),
                "the walk re-targeted to the player's new block"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `CamelAi.RandomSitting.checkExtraStartConditions` ends with
    /// `body.canCamelChangePose()`. `Camel.canCamelChangePose` is
    /// `wouldNotSuffocateAtTargetPose(STANDING)` while it sits: the standing
    /// box is 2.375 tall against the sitting pose's 0.945, so a sitting camel
    /// under a two-block ceiling has no room to stand and must not try.
    #[test]
    #[ignore = "daily"]
    fn a_camel_changes_pose_only_when_the_other_pose_fits() {
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                for x in -1..=1 {
                    for z in -1..=1 {
                        world.chunks.insert(
                            (x, z),
                            std::sync::Arc::new(crate::chunk::Chunk::empty(x, z)),
                        );
                    }
                }
                let stone = registry.default_state("minecraft:stone").unwrap();
                for x in -2..=2 {
                    for z in -2..=2 {
                        world.set(x, 63, z, stone).unwrap();
                    }
                }
                // In the standing camel's box (y 64..66.375) but above the
                // sitting one (y 64..64.945): blocks standing only.
                world.set(0, 65, 0, stone).unwrap();
            },
            |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:camel"].clone());
                let sitting_camel = |id: u32, x: f64| {
                    let mut m = Mob::new(id, kind.clone(), Vec3::new(x, 64.0, 0.5), 0.0);
                    register(&mut m);
                    m.extra.camel_sitting = true;
                    // 20 seconds in the pose (`getPoseTime() >= 20 * 20`).
                    m.extra.egg_time = (i64::from(m.age) - 401) as i32;
                    m.on_ground = true;
                    m.random.set_seed(1234 + i64::from(id));
                    m
                };
                // Under the ceiling, and out in the open.
                let mut blocked = sitting_camel(1, 0.5);
                let mut open = sitting_camel(2, 5.5);
                let mut events = Vec::new();
                let mut fixture = crate::health::TestLevel::new(0);
                let mut cx = Cx {
                    w,
                    level: &mut fixture.level(),
                    events: &mut events,
                };
                let mut goal = RandomSitting;
                // The random gate fires within a few asks when it is reached.
                for _ in 0..200 {
                    assert!(
                        !goal.can_use(&mut blocked, &mut cx),
                        "a sitting camel stood up into the ceiling"
                    );
                }
                assert!(
                    (0..200).any(|_| goal.can_use(&mut open, &mut cx)),
                    "with room to stand the goal should fire"
                );
            },
        );
        assert!(ran, "vanilla data is missing");
    }
}
