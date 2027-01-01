//! Camels (`Camel`): ridden by two, sitting down and standing up now and
//! then, dashing instead of jumping, eating cactus, always "tame".
use super::{
    Mob, MobEvent, MobWorld,
    anim::{Poses, State},
    goals::{
        AnimalPanic, BrainLookAround, Breed, Cx, Float, FollowParent, Goal, LookAtPlayer, MOVE,
        Tempt, goal_clone,
    },
};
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
    g.add(5, IdleMovement::new(i64::from(m.id)));
    g.add(6, LookAtPlayer::new(6.0));
    // CamelAi: the brain's `RandomLookAround`, not the goal of that name.
    g.add(7, BrainLookAround::new((150, 250), 30.0, 0.0, 0.0));
    // finalizeSpawn: fully standing.
    reset_pose_to_full_stand(m);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Idle {
    Stroll,
    Walk,
    Pose,
    Pause,
}

/// `CamelAi.initIdleActivity`: one RunOne, only while there is no walk target.
#[derive(Clone, Debug)]
struct IdleMovement {
    order: [Idle; 4],
    random: LegacyRandom,
    walk: WalkToLookTarget,
    running: Idle,
    pause_until: i64,
}

impl IdleMovement {
    fn new(seed: i64) -> Self {
        Self {
            order: [Idle::Stroll, Idle::Walk, Idle::Pose, Idle::Pause],
            random: LegacyRandom::new(seed),
            walk: WalkToLookTarget { target_block: None },
            running: Idle::Pause,
            pause_until: 0,
        }
    }

    /// `ShufflingList.shuffle`: all weights are one, so -pow(draw, 1)
    /// sorts largest draw first. Draw in the previous order, even for
    /// ineligible entries, from the list's own stream.
    fn choose(&mut self, mut eligible: impl FnMut(Idle, &mut WalkToLookTarget) -> bool) -> Idle {
        let mut ranked = self.order.map(|action| (action, self.random.next_float()));
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        self.order = ranked.map(|(action, _)| action);
        self.order
            .into_iter()
            .find(|&action| eligible(action, &mut self.walk))
            .expect("DoNothing can always start")
    }
}

impl Goal for IdleMovement {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.running = self.choose(|action, walk| match action {
            Idle::Stroll => !refuse_to_move(m) && !super::riders::mob_controlled(m, cx.w),
            Idle::Walk => walk.can_use(m, cx),
            Idle::Pose => RandomSitting.can_use(m, cx),
            Idle::Pause => true,
        });
        true
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        match self.running {
            // RandomStroll.stroll succeeds even when it finds no position.
            Idle::Stroll => {
                if let Some(pos) = m.land_random_pos(cx.w, 10, 7) {
                    m.nav_move_to(cx.w, pos, 2.0);
                }
            }
            Idle::Walk => self.walk.start(m, cx),
            Idle::Pose => RandomSitting.start(m, cx),
            Idle::Pause => {
                self.pause_until = i64::from(m.age)
                    + 30
                    + i64::from(cx.level.random().next_int_bound(31).unwrap_or(0));
            }
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        match self.running {
            Idle::Stroll => !m.ai.nav.is_done() && !super::riders::mob_controlled(m, cx.w),
            Idle::Walk => self.walk.can_continue(m, cx),
            Idle::Pose => false,
            Idle::Pause => i64::from(m.age) <= self.pause_until,
        }
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if self.running == Idle::Walk {
            self.walk.tick(m, cx);
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        match self.running {
            Idle::Stroll => m.nav_stop(),
            Idle::Walk => self.walk.stop(m, cx),
            _ => {}
        }
    }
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
    }
    fn can_continue(&mut self, _m: &mut Mob, _cx: &mut Cx) -> bool {
        false
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        // Behavior.tryStart draws even for a fixed duration.
        let _ = cx.level.random().next_int_bound(1);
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
    let look = m.extra.movement_trig.view_vector(m.head_pitch, m.yaw);
    let direction = Vec3::new(look.x, 0.0, look.z).normalize();
    let speed = m.movement_speed();
    // 22.2222F * amount is a float in vanilla, then times the double speed
    // and the block's speed factor (honey and soul sand: 0.4).
    let k = f64::from(22.2222_f32 * amount) * speed * f64::from(speed_factor);
    m.velocity.x += direction.x * k;
    m.velocity.z += direction.z * k;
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
    let baby = m.is_baby();
    macro_rules! name {
        ($n:literal) => {
            if baby {
                concat!("CamelBabyAnimation.CAMEL_BABY_", $n)
            } else {
                concat!("CamelAnimation.CAMEL_", $n)
            }
        };
    }
    if let Some(walk) = animations.get(name!("WALK")) {
        walk.apply_walk(s.pos, s.speed, 2.0, 2.5, p);
    }
    let age = s.age;
    for (state, name) in [
        (&m.anim.states[0], name!("SIT")),
        (&m.anim.states[1], name!("SIT_POSE")),
        (&m.anim.states[2], name!("STANDUP")),
        (&m.anim.states[3], name!("IDLE")),
        (&m.anim.states[4], name!("DASH")),
    ] {
        if let Some(ms) = state.millis(age)
            && let Some(a) = animations.get(name)
        {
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
mod tests;
