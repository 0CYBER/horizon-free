//! Goats (`Goat`, `GoatAi`): the lowered head (`lowerHeadTick`, entity
//! events 58 and 59) and the ram activity: `PrepareRamNearestTarget` picks
//! the nearest living thing it can see, walks to a spot four to seven
//! blocks away in a straight line and waits there 20 ticks with its head
//! down (an armor stand is such a target while `mobGriefing` is on);
//! `RamTarget` then charges at it, knocks it back, or breaks a horn
//! on a log, stone or ore. Both are one goal here. The long jump activity is
//! the frog's goal (frog.rs) with the goat's numbers.
use super::{
    Damage, DamageKind, Mob, MobEvent, MobWorld, PlayerKey, TargetInfo, Who,
    goals::{Cx, Goal, LOOK, MOVE, goal_clone},
};
use horizon_core::{geometry::Vec3, random::RandomSource};
use mod_api::SoundSource;

/// `GoatAi.TIME_BETWEEN_RAMS` and `TIME_BETWEEN_RAMS_SCREAMER`.
const RAMS: (i32, i32) = (600, 6000);
const RAMS_SCREAMER: (i32, i32) = (100, 300);
const RAM_PREPARE_TIME: i64 = 20;
const MIN_RAM_DISTANCE: i32 = 4;
const MAX_RAM_DISTANCE: i32 = 7;
/// `PrepareRamNearestTarget.TIME_OUT_DURATION` and `RamTarget`'s.
const PREPARE_TIME_OUT: i32 = 160;
const RAM_TIME_OUT: i32 = 200;
/// `NEAREST_VISIBLE_LIVING_ENTITIES` reaches 16 blocks.
const SENSE_RANGE: f64 = 16.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Done,
    Prepare,
    /// `RAM_TARGET` is set; `RamTarget` starts on the next tick.
    RamStart,
    Ram,
}
/// The `LivingEntity` a ram aims at: a player or a mob, or an armor stand
/// (kept outside the mob list) by its id.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Living(Who),
    Stand(u32),
}
#[derive(Clone, Copy, Debug)]
struct Candidate {
    start: [i32; 3],
    target_pos: [i32; 3],
    target: Target,
}
fn target_info(w: &MobWorld, target: Target) -> Option<TargetInfo> {
    match target {
        Target::Living(who) => w.target_info(who),
        Target::Stand(id) => w.armor_stands.iter().find(|s| s.0 == id).map(|s| s.1),
    }
}
/// `Sensing.hasLineOfSight`: an armor stand's is `LivingEntity.hasLineOfSight`
/// from the goat's eyes to the stand's, as a mob's.
fn sees(m: &mut Mob, w: &MobWorld, target: Target) -> bool {
    match target {
        Target::Living(who) => m.sees(w, who),
        Target::Stand(_) => target_info(w, target).is_some_and(|t| {
            let eye = Vec3::new(m.position.x, m.eye_y(), m.position.z);
            let to = Vec3::new(t.position.x, t.eye_y, t.position.z);
            w.line_of_sight_for(Some(m.position.y), eye, to)
        }),
    }
}
/// `GoatAi.RAM_TARGET_CONDITIONS`' selector, its world-border part
/// (`WorldBorder.isWithinBounds(AABB)`: both the near corner and the far
/// corner, shrunk by `1e-5`, inside): no ram target outside the border is
/// picked or hit. A world with no border in this snapshot has none to be
/// outside of.
fn within_border(w: &MobWorld, bounds: horizon_core::geometry::Aabb) -> bool {
    w.border.is_none_or(|b| {
        let lo = bounds.min_position();
        let hi = bounds.max_position();
        let shrink = f64::from(1e-5_f32);
        b.is_within_bounds(lo.x, lo.z, 0.0) && b.is_within_bounds(hi.x - shrink, hi.z - shrink, 0.0)
    })
}
/// `GoatAi.RAM_TARGET_CONDITIONS` for an armor stand: `mobGriefing` on,
/// `canBeSeenAsEnemy` (not `Invulnerable`), and inside the world border.
fn rams_stand(w: &MobWorld, t: &TargetInfo) -> bool {
    w.mob_griefing && t.can_be_seen_as_enemy && within_border(w, t.bounds)
}

/// The lowered head and the ram behaviours' state. `RAM_COOLDOWN_TICKS` is a
/// brain memory (`ram_cooldown_ticks`), saved with the others.
#[derive(Clone, Debug, Default)]
pub struct State {
    lower_head_tick: i32,
    lowering_head: bool,
    phase: Phase,
    candidate: Option<Candidate>,
    reached_at: Option<i32>,
    /// `RAM_TARGET`, and the direction of the charge.
    ram_target: Option<Vec3>,
    ram_direction: Vec3,
    time: i32,
    /// `LivingEntity.discardFriction`, set through the long jump.
    pub discard_friction: bool,
    /// Mob age when `frog::sample_cooldown` last set `LONG_JUMP_COOLDOWN_TICKS`.
    pub(super) cooldown_sampled_age: Option<u32>,
}

pub fn register(m: &mut Mob) {
    m.ai.goals.add(2, Ram);
    // `GoatAi.initLongJumpActivity`: the long jump activity comes after the
    // ram activity and before the idle one.
    m.ai.goals.add(2, super::frog::LongJump::default());
}
/// `SetWalkTargetFromLookTarget.create(1.0, 3)` of `GoatAi`'s idle
/// movement behaviours: walk toward the player being looked at
/// (`SetEntityLookTargetSometimes(PLAYER, 6.0, 30..60)`) while farther than
/// 3 blocks from it, at speed 1.0.
#[derive(Clone, Debug)]
pub(super) struct WalkToLookTarget {
    /// The block the current walk targets (the player's, refreshed in
    /// `tick` as in the behaviour, which re-reads the look target).
    pub(super) target_block: Option<[i32; 3]>,
}
impl WalkToLookTarget {
    /// The player whose eye the current look target is, with their position:
    /// of every player of the level, the first whose eye matches the wanted
    /// point. The look control keeps only coordinates, so the eye match is
    /// how the looked-at player is told apart from the rest.
    fn looked_at_player(m: &Mob, cx: &Cx) -> Option<(PlayerKey, Vec3)> {
        // `cooldown` is the look control's recently-aimed timer (`set_look_at`
        // refreshes it): an expired look leaves stale coordinates behind, and
        // only a live one counts.
        if m.ai.look.cooldown <= 0 {
            return None;
        }
        let wanted = Vec3::new(
            m.ai.look.wanted[0],
            m.ai.look.wanted[1],
            m.ai.look.wanted[2],
        );
        cx.w.level_players()
            .find(|(_, p)| wanted.distance_squared(Vec3::new(p.eye[0], p.eye[1], p.eye[2])) <= 0.25)
            .map(|(key, p)| (key, p.position))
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
        let Some((key, at)) = Self::looked_at_player(m, cx) else {
            return false;
        };
        if !cx.w.as_player(m, key, |m, w| m.can_see_player(w, 6.0)) {
            return false;
        }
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
        !m.ai.nav.is_done()
            && Self::looked_at_player(m, cx).is_some_and(|(_, at)| {
                let distance = m.distance_sqr(at);
                distance > 3.0 * 3.0 && distance <= 6.0 * 6.0
            })
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 1.0);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        // The behaviour re-reads the look target every tick: follow the
        // player to its current block instead of the one at goal start.
        let Some((_, at)) = Self::looked_at_player(m, cx) else {
            return;
        };
        let block = Self::block_of(at);
        if self.target_block != Some(block)
            && let Some(path) = m.create_path_to(cx.w, block, 3)
        {
            m.nav_move_to_path(cx.w, Some(path), 1.0);
            self.target_block = Some(block);
        }
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.target_block = None;
        m.nav_stop();
    }
}

/// The goat's long jump activity is the one in use: `GoatAi` tries the ram
/// activity first, so the ram cooldown runs, and the long jump activity wants
/// no tempting player, no breed target and no walk target (the navigation is
/// idle).
pub(super) fn long_jump_activity(m: &mut Mob, w: &MobWorld) -> bool {
    ram_cooldown(m) > 0 && m.ai.nav.is_done() && !tempted(m, w) && !breeding(m, w)
}
/// `TemptingSensor.forAnimal`: any player of the level within 10 blocks
/// holds goat food (`TEMPTING_PLAYER` is set).
fn tempted(m: &Mob, w: &MobWorld) -> bool {
    let holds = |item: &Option<std::sync::Arc<str>>| {
        item.as_deref()
            .is_some_and(|i| m.kind.food.iter().any(|f| f.as_str() == i))
    };
    w.level_players().any(|(key, p)| {
        p.alive
            && !p.spectator
            && m.distance_sqr(p.position) <= 100.0
            && (holds(&p.main_hand) || holds(&p.off_hand))
            // `!body.hasPassenger(player)`: this player, not any rider.
            && p.riding_vehicle != Some(m.id)
            && m.extra.rider.is_none_or(|rider| key.0 != Some(rider))
    })
}
/// `AnimalMakeLove.checkExtraStartConditions`: the goat is in love and an
/// adult goat in love is near, so `BREED_TARGET` is set or about to be.
/// `findValidBreedPartner` searches the *visible* living entities for one
/// that is not panicking, so a panicking or unseen partner sets no target.
fn breeding(m: &mut Mob, w: &MobWorld) -> bool {
    if m.extra.in_love <= 0 {
        return false;
    }
    let id = m.id;
    w.nearest(m.position, 8.0, move |s| {
        s.id != id
            && s.species == super::Species::Goat
            && s.in_love
            && !s.baby
            && !s.panicking
            && m.sees(w, Who::Mob(s.id))
    })
    .is_some()
}

/// `Goat.handleEntityEvent`: 58 lowers the head, 59 raises it.
pub fn entity_event(m: &mut Mob, event: u8) {
    match event {
        58 => m.extra.goat.lowering_head = true,
        59 => m.extra.goat.lowering_head = false,
        _ => {}
    }
}
/// `Entity.setPose` and the `refreshDimensions` it triggers, for a goat of a
/// server: the pose's box (`Goat.getDefaultDimensions` scales a long jump's
/// by 0.7), and a box that grew (the goat lands) is moved to a free spot
/// (`fudgePositionAfterSizeChange`).
pub fn set_pose(m: &mut Mob, w: &MobWorld, id: u8) {
    let (old_w, old_h, _) = m.dims();
    m.extra.pose = id;
    m.refresh_dimensions_after(w, old_w, old_h);
}
/// `Goat.aiStep`'s `lowerHeadTick`; a client runs it too.
pub fn tick(m: &mut Mob) {
    let g = &mut m.extra.goat;
    g.lower_head_tick += if g.lowering_head { 1 } else { -2 };
    g.lower_head_tick = g.lower_head_tick.clamp(0, 20);
    // `CountDownCooldownTicks(RAM_COOLDOWN_TICKS)`: one less each tick, erased
    // once it runs out.
    let cooldown = ram_cooldown(m);
    if cooldown > 0 {
        set_ram_cooldown(m, cooldown - 1);
    }
    // `CountDownCooldownTicks(LONG_JUMP_COOLDOWN_TICKS)` of the core activity.
    super::frog::count_down_cooldown(m);
}
/// `RAM_COOLDOWN_TICKS`: 0 when absent.
pub fn ram_cooldown(m: &Mob) -> i32 {
    m.extra
        .memories
        .iter()
        .find(|x| x.0 == RAM_COOLDOWN)
        .map_or(0, |x| x.1 as i32)
}
fn set_ram_cooldown(m: &mut Mob, ticks: i32) {
    let memories = &mut m.extra.memories;
    match memories.iter().position(|x| x.0 == RAM_COOLDOWN) {
        Some(i) if ticks > 0 => memories[i].1 = i64::from(ticks),
        Some(i) => {
            memories.remove(i);
        }
        None if ticks > 0 => memories.push((RAM_COOLDOWN, i64::from(ticks), i64::MAX)),
        None => {}
    }
}
const RAM_COOLDOWN: &str = "ram_cooldown_ticks";
/// `Goat.getRammingXHeadRot`.
pub fn ramming_x_head_rot(m: &Mob) -> f32 {
    let max = if m.is_baby() { 52.5_f32 } else { 30.0 };
    m.extra.goat.lower_head_tick as f32 / 20.0 * max * (std::f32::consts::PI / 180.0)
}
/// A server's `level.broadcastEntityEvent(goat, 58 or 59)`, sent when it
/// changes what the goat does.
fn lower_head(m: &mut Mob, events: &mut Vec<MobEvent>, lower: bool) {
    if m.extra.goat.lowering_head != lower {
        let event: i8 = if lower { 58 } else { 59 };
        entity_event(m, event as u8);
        let at = [m.position.x, m.position.y, m.position.z];
        events.push(MobEvent::EntityEvent {
            mob: m.id,
            event,
            at,
        });
    }
}
fn between(m: &mut Mob, (min, max): (i32, i32)) -> i32 {
    m.random.next_int_between_inclusive(min, max).unwrap_or(min)
}
fn rams(m: &Mob) -> (i32, i32) {
    if m.extra.screaming {
        RAMS_SCREAMER
    } else {
        RAMS
    }
}
fn block_of(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}
fn play(m: &Mob, events: &mut Vec<MobEvent>, sound: &'static str, pitch: f32) {
    // PrepareRamNearestTarget / RamTarget use the level overload even when
    // Silent is set; the receiving client's bound instance checks silence.
    events.push(MobEvent::bound_sound(
        m,
        sound,
        SoundSource::Neutral,
        1.0,
        pitch,
    ));
}

/// `PrepareRamNearestTarget.isWalkableBlock`.
fn walkable(m: &Mob, w: &MobWorld, p: [i32; 3]) -> bool {
    m.stable_destination(w, p) && m.malus(w.path_type_static(p[0], p[1], p[2])) == 0.0
}
/// `PrepareRamNearestTarget.calculateRammingStartPosition`.
fn ramming_start(m: &mut Mob, w: &MobWorld, target: [i32; 3]) -> Option<[i32; 3]> {
    if !walkable(m, w, target) {
        return None;
    }
    // Direction.Plane.HORIZONTAL: north, east, south, west.
    let mut starts = Vec::new();
    for (dx, dz) in [(0, -1), (1, 0), (0, 1), (-1, 0)] {
        let mut p = target;
        for _ in 0..MAX_RAM_DISTANCE {
            p = [p[0] + dx, p[1], p[2] + dz];
            if !walkable(m, w, p) {
                p = [p[0] - dx, p[1], p[2] - dz];
                break;
            }
        }
        let manhattan =
            (p[0] - target[0]).abs() + (p[1] - target[1]).abs() + (p[2] - target[2]).abs();
        if manhattan >= MIN_RAM_DISTANCE {
            starts.push(p);
        }
    }
    let here = block_of(m.position);
    let sqr = |p: &[i32; 3]| {
        (0..3)
            .map(|i| i64::from(p[i] - here[i]).pow(2))
            .sum::<i64>()
    };
    starts.sort_by_key(sqr);
    starts
        .into_iter()
        .find(|&p| m.create_path_to(w, p, 0).is_some_and(|path| path.reached))
}
/// `PrepareRamNearestTarget.chooseRamPosition`.
fn choose(m: &mut Mob, w: &MobWorld, target: Target) {
    let g = &mut m.extra.goat;
    g.reached_at = None;
    let Some(t) = target_info(w, target) else {
        g.candidate = None;
        return;
    };
    let target_pos = block_of(t.position);
    m.extra.goat.candidate = ramming_start(m, w, target_pos).map(|start| Candidate {
        start,
        target_pos,
        target,
    });
}
/// The nearest living thing the goat sees that `RAM_TARGET_CONDITIONS`
/// allow: not a goat, a player who is not creative or a spectator, an armor
/// stand only while `mobGriefing` is on.
fn nearest_target(m: &mut Mob, w: &MobWorld) -> Option<Target> {
    let mut best: Option<(Target, f64)> = None;
    if let Some(p) = w.selected_player()
        && p.alive
        && !p.creative
        && !p.spectator
        && !p.allies.contains(&m.id)
        && within_border(w, p.bounds)
        && m.distance_sqr(p.position) <= SENSE_RANGE * SENSE_RANGE
        && m.sees(w, Who::Player)
    {
        best = Some((Target::Living(Who::Player), m.distance_sqr(p.position)));
    }
    let id = m.id;
    let best_distance = best.as_ref().map(|(_, distance)| *distance);
    if let Some(s) = w.nearest(m.position, SENSE_RANGE, |s| {
        s.id != id
            && s.species != super::Species::Goat
            && !s.playing_dead
            && within_border(w, s.bounds)
            && best_distance.is_none_or(|distance| m.distance_sqr(s.position) < distance)
            && m.sees(w, Who::Mob(s.id))
    }) {
        let d = m.distance_sqr(s.position);
        if best.is_none_or(|b| d < b.1) {
            best = Some((Target::Living(Who::Mob(s.id)), d));
        }
    }
    // `NEAREST_VISIBLE_LIVING_ENTITIES` holds the armor stands too.
    for &(stand, t) in w.armor_stands {
        let d = m.distance_sqr(t.position);
        if d <= SENSE_RANGE * SENSE_RANGE
            && rams_stand(w, &t)
            && best.is_none_or(|b| d < b.1)
            && sees(m, w, Target::Stand(stand))
        {
            best = Some((Target::Stand(stand), d));
        }
    }
    best.map(|b| b.0)
}

/// `PrepareRamNearestTarget` and `RamTarget` of the ram activity.
#[derive(Clone, Debug)]
struct Ram;
impl Goal for Ram {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `GoatAi.initRamActivity`: the ram activity wants the cooldown over,
        // no tempting player and no breed target, and `updateActivity` picks
        // RAM before IDLE: a goat being fed or bred only follows.
        ram_cooldown(m) <= 0 && !tempted(m, cx.w) && !breeding(m, cx.w)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        match m.extra.goat.phase {
            Phase::Done => false,
            Phase::Prepare => {
                // `GoatAi.updateActivity` runs every tick: a player who starts
                // feeding the goat, or a breed target that appears, switches the
                // activity away and `PrepareRamNearestTarget.stop` starts the
                // cooldown. (A charge under way keeps `RAM_TARGET`; only its own
                // `canStillUse` ends that one.)
                let g = &m.extra.goat;
                let (time, target_alive) = (
                    g.time,
                    g.candidate
                        .is_some_and(|c| target_info(cx.w, c.target).is_some_and(|t| t.alive)),
                );
                !tempted(m, cx.w) && !breeding(m, cx.w) && time <= PREPARE_TIME_OUT && target_alive
            }
            Phase::RamStart | Phase::Ram => {
                let g = &m.extra.goat;
                g.ram_target.is_some() && g.time <= RAM_TIME_OUT
            }
        }
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.extra.goat.phase = Phase::Prepare;
        m.extra.goat.time = 0;
        m.extra.goat.reached_at = None;
        m.extra.goat.candidate = None;
        if let Some(target) = nearest_target(m, cx.w) {
            choose(m, cx.w, target);
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        match m.extra.goat.phase {
            // PrepareRamNearestTarget.stop: no ram target, so the head comes
            // up and the cooldown starts.
            Phase::Prepare => {
                lower_head(m, cx.events, false);
                let wait = rams(m).0;
                set_ram_cooldown(m, wait);
            }
            // RamTarget.finishRam (also what its timeout leaves undone).
            Phase::RamStart | Phase::Ram => finish_ram(m, cx.events),
            Phase::Done => {}
        }
        m.extra.goat.phase = Phase::Done;
        m.extra.goat.candidate = None;
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.extra.goat.time += 1;
        match m.extra.goat.phase {
            Phase::Prepare => prepare_tick(m, cx),
            Phase::RamStart => {
                // RamTarget.start: charge from here at the ram target.
                let (Some(target), here) = (m.extra.goat.ram_target, block_of(m.position)) else {
                    return;
                };
                let d = Vec3::new(
                    f64::from(here[0]) - target.x,
                    0.0,
                    f64::from(here[2]) - target.z,
                );
                m.extra.goat.ram_direction = d.normalize();
                m.extra.goat.phase = Phase::Ram;
                m.extra.goat.time = 0;
                m.nav_move_to_entity(cx.w, [target.x, target.y, target.z], 0, 3.0);
                ram_tick(m, cx);
            }
            Phase::Ram => ram_tick(m, cx),
            Phase::Done => {}
        }
    }
}
/// `PrepareRamNearestTarget.tick`.
fn prepare_tick(m: &mut Mob, cx: &mut Cx) {
    let Some(c) = m.extra.goat.candidate else {
        return;
    };
    let Some(t) = target_info(cx.w, c.target) else {
        return;
    };
    m.look_at([t.position.x, t.eye_y, t.position.z]);
    let now = m.age as i32;
    let at = [
        f64::from(c.start[0]) + 0.5,
        f64::from(c.start[1]),
        f64::from(c.start[2]) + 0.5,
    ];
    if m.ai.nav.is_done() && block_of(m.position) != c.start {
        m.nav_move_to_entity(cx.w, at, 0, 1.25);
    }
    if block_of(t.position) != c.target_pos {
        // The target moved: the head comes up and a new spot is chosen.
        lower_head(m, cx.events, false);
        m.nav_stop();
        choose(m, cx.w, c.target);
    } else if block_of(m.position) == c.start {
        lower_head(m, cx.events, true);
        let since = *m.extra.goat.reached_at.get_or_insert(now);
        if i64::from(now - since) >= RAM_PREPARE_TIME {
            // getEdgeOfBlock.
            let (x, z) = (
                f64::from(c.target_pos[0])
                    + 0.5
                    + 0.5 * f64::from(sign(c.target_pos[0] - c.start[0])),
                f64::from(c.target_pos[2])
                    + 0.5
                    + 0.5 * f64::from(sign(c.target_pos[2] - c.start[2])),
            );
            m.extra.goat.ram_target = Some(Vec3::new(x, f64::from(c.target_pos[1]), z));
            let sound = if m.extra.screaming {
                "entity.goat.screaming.prepare_ram"
            } else {
                "entity.goat.prepare_ram"
            };
            let pitch = m.voice_pitch();
            play(m, cx.events, sound, pitch);
            m.extra.goat.candidate = None;
            m.extra.goat.phase = Phase::RamStart;
        }
    }
}
fn sign(v: i32) -> i32 {
    v.signum()
}
/// `RamTarget.tick`.
fn ram_tick(m: &mut Mob, cx: &mut Cx) {
    let impact = if m.extra.screaming {
        "entity.goat.screaming.ram_impact"
    } else {
        "entity.goat.ram_impact"
    };
    let from = [m.position.x, m.position.y, m.position.z];
    if let Some(target) = rammed(m, cx.w) {
        // hurtServer by `noAggroMobAttack`, then the knockback.
        let amount = m.attrs.attack_damage;
        match target {
            Target::Living(Who::Player) => {
                cx.events
                    .push(cx.w.route_player_event(MobEvent::DamagePlayer {
                        amount,
                        from,
                        kind: "minecraft:mob_attack_no_aggro",
                        attack: true,
                        wielder: None,
                    }))
            }
            Target::Living(Who::Mob(id)) => cx.events.push(MobEvent::AttackMob {
                target: id,
                amount,
                // The same `noAggroMobAttack`: a ram angers no mob.
                source: Damage {
                    kind: DamageKind::MobAttackNoAggro,
                    ..Damage::mob(m.id, from)
                },
            }),
            // `ArmorStand.hurtServer` refuses `noAggroMobAttack`: it is in
            // neither `#can_break_armor_stand` nor `#always_kills_armor_stands`.
            Target::Stand(_) => {}
        }
        let level = |effect: &str| {
            m.extra
                .effects
                .iter()
                .find(|e| e.id == effect)
                .map_or(0, |e| e.amplifier + 1)
        };
        let boost = 0.25 * (level("minecraft:speed") - level("minecraft:slowness")) as f32;
        let factor = (m.ai.speed * 1.65).clamp(0.2, 3.0) + boost;
        // `blockingFactor * speedFactor` stays a float, then the force (a
        // double) scales it.
        let force = if m.is_baby() { 1.0 } else { 2.5 };
        let power = f64::from(factor) * force;
        let d = m.extra.goat.ram_direction;
        // The knockback's source is `mobAttack`, not the hurt's `noAggroMobAttack`.
        let source = Damage::mob(m.id, from);
        let event = match target {
            // A stand never uses an item, so `applyItemBlocking` blocks nothing.
            Target::Stand(stand) => MobEvent::KnockbackArmorStand {
                stand,
                power,
                x: d.x,
                z: d.z,
                source,
            },
            Target::Living(target) => MobEvent::Knockback {
                target,
                power,
                x: d.x,
                z: d.z,
                source,
                apply_blocking: Some(amount),
            },
        };
        cx.events.push(if target == Target::Living(Who::Player) {
            cx.w.route_player_event(event)
        } else {
            event
        });
        finish_ram(m, cx.events);
        play(m, cx.events, impact, 1.0);
    } else if rammed_horn_block(m, cx.w) {
        play(m, cx.events, impact, 1.0);
        if drop_horn(m, cx.events) {
            play(m, cx.events, "entity.goat.horn_break", 1.0);
        }
        finish_ram(m, cx.events);
    } else if m.ai.nav.is_done() || m.extra.goat.ram_target.is_none() {
        // The walk target is gone: the charge ended where it could.
        finish_ram(m, cx.events);
    }
}
/// The first living thing in the goat's box that `RAM_TARGET_CONDITIONS`
/// allow. Vanilla takes `getNearbyEntities(...).get(0)`: the level's entity
/// list order, filtered by the conditions (not a goat, inside the world
/// border, an armor stand only while `mobGriefing` is on). This side keeps
/// its mobs in snapshot order and the player and armor stands in separate
/// lists, so the charge scans the mobs in snapshot order first, then the
/// player, then the stands: a player does not jump the queue, and a
/// candidate outside the border is passed over for the next inside it.
fn rammed(m: &Mob, w: &MobWorld) -> Option<Target> {
    let bounds = m.bounds();
    if let Some(s) = w.others_near(bounds).find(|s| {
        s.id != m.id
            && s.alive
            && s.species != super::Species::Goat
            && !s.playing_dead
            && within_border(w, s.bounds)
            && s.bounds.intersects(bounds)
    }) {
        return Some(Target::Living(Who::Mob(s.id)));
    }
    if let Some(p) = w.selected_player()
        && p.alive
        && !p.creative
        && !p.spectator
        && !p.allies.contains(&m.id)
        && within_border(w, p.bounds)
        && p.bounds.intersects(bounds)
    {
        return Some(Target::Living(Who::Player));
    }
    w.armor_stands
        .iter()
        .find(|(_, t)| rams_stand(w, t) && t.bounds.intersects(bounds))
        .map(|&(stand, _)| Target::Stand(stand))
}
/// `RamTarget.hasRammedHornBreakingBlock`: the block one step ahead, or the
/// one above it, snaps a horn.
fn rammed_horn_block(m: &Mob, w: &MobWorld) -> bool {
    let ahead = Vec3::new(m.velocity.x, 0.0, m.velocity.z).normalize();
    let at = block_of(m.position.add_vector(ahead));
    let snaps =
        |p: [i32; 3]| w.has_tag("minecraft:snaps_goat_horn", w.block_name(p[0], p[1], p[2]));
    snaps(at) || snaps([at[0], at[1] + 1, at[2]])
}
/// `Goat.dropHorn`: one of the horns it still has comes off and drops.
fn drop_horn(m: &mut Mob, events: &mut Vec<MobEvent>) -> bool {
    if m.is_baby() {
        return false;
    }
    let [left_lost, right_lost] = m.extra.lost_horns;
    if left_lost && right_lost {
        return false;
    }
    let lose_left = if left_lost {
        false
    } else if right_lost {
        true
    } else {
        m.random.next_boolean()
    };
    m.extra.lost_horns[usize::from(!lose_left)] = true;
    // `Mth.randomBetween(this.random, ..)` for the push, drawn after createHorn.
    let mut between = |min: f32, max: f32| f64::from(m.random.next_float() * (max - min) + min);
    let motion = [between(-0.2, 0.2), between(0.3, 0.7), between(-0.2, 0.2)];
    events.push(MobEvent::DropGoatHorn {
        mob: m.id,
        screaming: m.extra.screaming,
        at: [m.position.x, m.position.y, m.position.z],
        motion,
    });
    true
}
/// `Goat.createHorn`: the instrument is a random pick (by a random seeded
/// with the goat's UUID hash) from `#regular_goat_horns` or, for a screaming
/// goat, `#screaming_goat_horns`, as the world's packs bind those tags
/// (`members`, in tag order). An emptied tag drops a plain goat horn
/// (`None`); a world whose item table carries no instrument tags keeps
/// vanilla's lists.
pub fn create_horn(uuid: [i32; 4], screaming: bool, members: Option<&[String]>) -> Option<String> {
    const REGULAR: [&str; 4] = [
        "minecraft:ponder_goat_horn",
        "minecraft:sing_goat_horn",
        "minecraft:seek_goat_horn",
        "minecraft:feel_goat_horn",
    ];
    const SCREAMING: [&str; 4] = [
        "minecraft:admire_goat_horn",
        "minecraft:call_goat_horn",
        "minecraft:yearn_goat_horn",
        "minecraft:dream_goat_horn",
    ];
    // The UUID's Java hash code: the two halves xored, then folded to an int.
    let [a, b, c, d] = uuid;
    let mut random = horizon_core::random::LegacyRandom::new(i64::from(a ^ b ^ c ^ d));
    match members {
        Some(members) => {
            if members.is_empty() {
                None
            } else {
                Some(
                    members[random.next_int_bound(members.len() as i32).unwrap_or(0) as usize]
                        .clone(),
                )
            }
        }
        None => {
            let list = if screaming { SCREAMING } else { REGULAR };
            Some(list[random.next_int_bound(list.len() as i32).unwrap_or(0) as usize].to_string())
        }
    }
}
/// `RamTarget.finishRam`.
fn finish_ram(m: &mut Mob, events: &mut Vec<MobEvent>) {
    lower_head(m, events, false);
    let wait = rams(m);
    let cooldown = between(m, wait);
    set_ram_cooldown(m, cooldown);
    m.extra.goat.ram_target = None;
    m.extra.goat.phase = Phase::Done;
}

/// `Goat.addAdditionalSaveData` and the `GoatAi` brain memory Horizon writes
/// with it: the screaming flag, the missing horns and the long jump cooldown
/// (`LONG_JUMP_COOLDOWN_TICKS`, an integer memory in the brain).
pub fn write_nbt(m: &Mob, map: &mut horizon_core::nbt::Compound) {
    use horizon_core::nbt::Tag;
    map.insert(
        "IsScreamingGoat".into(),
        Tag::Byte(i8::from(m.extra.screaming)),
    );
    let [left, right] = m.extra.lost_horns;
    map.insert("HasLeftHorn".into(), Tag::Byte(i8::from(!left)));
    map.insert("HasRightHorn".into(), Tag::Byte(i8::from(!right)));
    let brain = map
        .entry("Brain".into())
        .or_insert_with(|| Tag::Compound(Default::default()));
    if !matches!(brain, Tag::Compound(_)) {
        *brain = Tag::Compound(Default::default());
    }
    let Tag::Compound(brain) = brain else { return };
    let memories = brain
        .entry("memories".into())
        .or_insert_with(|| Tag::Compound(Default::default()));
    if !matches!(memories, Tag::Compound(_)) {
        *memories = Tag::Compound(Default::default());
    }
    let Tag::Compound(memories) = memories else {
        return;
    };
    match crate::mobs::frog::jump_cooldown(m) {
        Some(ticks) => {
            memories.insert(
                "minecraft:long_jump_cooling_down".into(),
                Tag::compound([("value", Tag::Int(ticks as i32))]),
            );
        }
        None => {
            memories.remove(&"minecraft:long_jump_cooling_down".into());
        }
    }
}

/// `Goat.readAdditionalSaveData` and `Brain.Packed`'s memory: the three own
/// fields and the ticks left of the long jump cooldown.
pub fn read_nbt(m: &mut Mob, tag: &horizon_core::nbt::Tag) {
    m.extra.screaming = crate::entity_nbt::flag(tag, "IsScreamingGoat");
    let horn = |key| !crate::entity_nbt::flag_or(tag, key, true);
    m.extra.lost_horns = [horn("HasLeftHorn"), horn("HasRightHorn")];
    let cooldown = tag
        .get("Brain")
        .and_then(|b| b.get("memories"))
        .and_then(|b| b.get("minecraft:long_jump_cooling_down"))
        .and_then(|m| crate::save::number(m.get("value")));
    crate::mobs::frog::set_jump_cooldown(m, cooldown);
}

#[cfg(test)]
mod long_jump_save_tests {
    use super::*;
    use crate::entity_nbt::{mob_from_nbt, mob_to_nbt};
    use horizon_core::nbt::Tag;
    use std::sync::Arc;

    fn goat() -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:goat".into();
        k.species = crate::mobs::Species::Goat;
        Mob::new(7, kind, Vec3::new(0.5, 0.0, 0.5), 0.0)
    }

    /// `GoatAi`'s activities register no `RandomLookAround`: the goat's only
    /// look behaviour is the sometimes-look at a player.
    #[test]
    fn a_goat_registers_no_random_look_around() {
        let mut m = goat();
        crate::mobs::ai::register(&mut m);
        assert!(m.ai.goals.has("LookAtPlayer"));
        assert!(!m.ai.goals.has("RandomLookAround"));
    }

    /// `GoatAi`'s `LONG_JUMP_COOLDOWN_TICKS` is a brain memory, and
    /// `Brain.Packed` saves every memory: `mob_to_nbt`/`mob_from_nbt` are the
    /// pair `Game::mob_tree_nbt` and `Game::load_mob` go through. Horizon
    /// counted the cooldown in the goat's memories and wrote no `Brain`, so a
    /// goat that had just long jumped came back ready to jump again.
    #[test]
    fn a_goat_keeps_its_long_jump_cooldown_through_a_save() {
        let mut m = goat();
        assert_eq!(crate::mobs::frog::jump_cooldown(&m), None);
        crate::mobs::frog::set_jump_cooldown(&mut m, Some(57));
        let saved = mob_to_nbt(&m, [1, 2, 3, 4], None, None, |_| None);
        assert_eq!(
            saved
                .get("Brain")
                .and_then(|b| b.get("memories"))
                .and_then(|b| b.get("minecraft:long_jump_cooling_down")),
            Some(&Tag::compound([("value", Tag::Int(57))])),
            "the save names the ticks left"
        );
        let types = std::collections::HashMap::from([(m.kind.id.clone(), m.kind.clone())]);
        let back = mob_from_nbt(&saved, &types, 2, None).unwrap();
        assert_eq!(
            crate::mobs::frog::jump_cooldown(&back),
            Some(57),
            "the reloaded cooldown"
        );
        // No cooldown writes no memory, even over a compound that names one.
        let saved = mob_to_nbt(&goat(), [1, 2, 3, 4], Some(&saved), None, |_| None);
        assert_eq!(
            saved
                .get("Brain")
                .and_then(|b| b.get("memories"))
                .and_then(|b| b.get("minecraft:long_jump_cooling_down")),
            None,
            "no cooldown, no key"
        );
    }
}

#[cfg(test)]
mod horn_tests {
    use super::*;

    /// `Goat.createHorn` picks from `#regular_goat_horns` /
    /// `#screaming_goat_horns` as bound: a pack's members replace vanilla's,
    /// an emptied tag drops the plain horn, and a table with no instrument
    /// tags keeps vanilla's lists.
    #[test]
    fn create_horn_reads_the_bound_tag_members() {
        let uuid = [3, 1, 4, 1];
        let pack = vec!["test:added_horn".to_string()];
        assert_eq!(
            create_horn(uuid, false, Some(&pack)).as_deref(),
            Some("test:added_horn"),
            "the pack's only member is the pick"
        );
        assert_eq!(
            create_horn(uuid, true, Some(&[])),
            None,
            "an emptied tag drops a plain horn"
        );
        let vanilla = create_horn(uuid, false, None).expect("vanilla lists pick a horn");
        assert!(
            [
                "minecraft:ponder_goat_horn",
                "minecraft:sing_goat_horn",
                "minecraft:seek_goat_horn",
                "minecraft:feel_goat_horn",
            ]
            .contains(&vanilla.as_str()),
            "no loaded tags: {vanilla} is not a vanilla regular horn"
        );
        assert_eq!(
            create_horn(uuid, false, None),
            create_horn(uuid, false, None),
            "the UUID-seeded pick is stable"
        );
        let screaming = create_horn(uuid, true, None).expect("vanilla lists pick a horn");
        assert!(
            [
                "minecraft:admire_goat_horn",
                "minecraft:call_goat_horn",
                "minecraft:yearn_goat_horn",
                "minecraft:dream_goat_horn",
            ]
            .contains(&screaming.as_str()),
            "screaming keeps its own list: {screaming}"
        );
    }
}

#[cfg(test)]
mod sound_tests {
    use super::*;

    #[test]
    fn ram_sound_keeps_a_silent_emitters_identity_and_does_not_draw_its_random() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = std::sync::Arc::make_mut(&mut kind);
        k.id = "minecraft:goat".into();
        k.species = super::super::Species::Goat;
        let mut goat = Mob::new(37, kind, Vec3::new(0.123456789, 64.0, -3.25), 0.0);
        goat.silent = true;
        let mut expected = goat.random.clone();
        let mut events = Vec::new();
        play(&goat, &mut events, "entity.goat.ram_impact", 1.0);
        let [
            MobEvent::BoundSound {
                mob,
                sound,
                at,
                source,
                volume,
                pitch,
            },
        ] = &events[..]
        else {
            panic!("the level sound must survive Silent and retain its emitter");
        };
        assert_eq!(
            (*mob, *sound, *source),
            (37, "entity.goat.ram_impact", SoundSource::Neutral)
        );
        assert_eq!(*at, [0.123456789, 64.0, -3.25]);
        assert_eq!((*volume, *pitch), (1.0, 1.0));
        assert_eq!(goat.random.next_long(), expected.next_long());
    }
}

#[cfg(test)]
mod ram_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};

    fn fake_goat() -> std::sync::Arc<super::super::MobType> {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = std::sync::Arc::make_mut(&mut kind);
        k.species = super::super::Species::Goat;
        k.food = std::sync::Arc::from(["minecraft:wheat".to_string()]);
        kind
    }

    /// `GoatAi.initRamActivity` wants `TEMPTING_PLAYER` and `BREED_TARGET`
    /// absent, and `GoatAi.updateActivity` picks RAM before IDLE: a goat being
    /// fed or bred only follows.
    #[test]
    #[ignore = "daily"]
    fn a_fed_or_bred_goat_starts_no_ram() {
        let kind = fake_goat();
        let mut partner = Mob::new(9, kind.clone(), Vec3::new(2.5, 64.0, 0.5), 0.0);
        partner.extra.in_love = 600;
        let others = [partner.seen(None, &crate::items::Items::empty())];
        let ran = with_test_world(&others, |w, _| {
            let mut damage = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut goat = Mob::new(7, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut due = |goat: &mut Mob, w: &MobWorld| {
                Ram.can_use(
                    goat,
                    &mut Cx {
                        w,
                        level: &mut damage.level(),
                        events: &mut events,
                    },
                )
            };
            assert!(due(&mut goat, w), "a ram is due");
            // `BREED_TARGET`: in love, with an adult goat in love nearby.
            goat.extra.in_love = 600;
            assert!(!due(&mut goat, w), "a goat being bred only follows");
            goat.extra.in_love = 0;
            // `TEMPTING_PLAYER`: a player within 10 blocks holding goat food.
            let mut fed = w.clone();
            let mut p = test_player(Vec3::new(0.5, 64.0, 3.5));
            p.main_hand = Some("minecraft:wheat".into());
            fed.player = Some(p);
            assert!(!due(&mut goat, &fed), "a goat being fed only follows");
            // Any other item is no temptation.
            let mut stone = w.clone();
            let mut p = test_player(Vec3::new(0.5, 64.0, 3.5));
            p.main_hand = Some("minecraft:stone".into());
            stone.player = Some(p);
            assert!(due(&mut goat, &stone));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `AnimalMakeLove.findValidBreedPartner` searches the visible living
    /// entities for a partner that is not panicking, so neither a panicking
    /// nor an unseen in-love goat sets `BREED_TARGET`: the ram activity is
    /// not suppressed for either, only for a calm partner in sight.
    #[test]
    #[ignore = "daily"]
    fn a_panicking_or_unseen_partner_does_not_block_a_ram() {
        use crate::mobs::world::with_built_test_world;
        let kind = fake_goat();
        let mut partner = Mob::new(9, kind.clone(), Vec3::new(2.5, 64.0, 0.5), 0.0);
        partner.extra.in_love = 600;
        let mut goat = Mob::new(7, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
        goat.extra.in_love = 600;
        let ram_due = |goat: &mut Mob, w: &MobWorld| {
            let mut damage = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            Ram.can_use(
                goat,
                &mut Cx {
                    w,
                    level: &mut damage.level(),
                    events: &mut events,
                },
            )
        };
        // A calm partner in sight is a breed target: no ram.
        let calm = [partner.seen(None, &crate::items::Items::empty())];
        let ran = with_test_world(&calm, |w, _| {
            let mut goat = goat.clone();
            assert!(!ram_due(&mut goat, w), "a calm partner in sight blocks");
        });
        assert!(ran, "vanilla data is missing");
        // A panicking partner is none: the ram is due again.
        partner.ai.panicking = true;
        let panicking = [partner.seen(None, &crate::items::Items::empty())];
        let ran = with_test_world(&panicking, |w, _| {
            let mut goat = goat.clone();
            assert!(ram_due(&mut goat, w), "a panicking partner does not block");
        });
        assert!(ran, "vanilla data is missing");
        partner.ai.panicking = false;
        // Behind a wall the partner is not in the visible list either.
        let calm = [partner.seen(None, &crate::items::Items::empty())];
        let ran = with_built_test_world(
            &calm,
            |world, registry| {
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                let stone = registry.default_state("minecraft:stone").unwrap();
                for y in [64, 65] {
                    world.set(1, y, 0, stone).unwrap();
                }
            },
            |w, _| {
                let mut goat = goat.clone();
                assert!(ram_due(&mut goat, w), "an unseen partner does not block");
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    /// `RamTarget.tick` posts the hit (`noAggroMobAttack`) and then its push,
    /// which names the damage the victim's `applyItemBlocking` runs again on.
    #[test]
    #[ignore = "daily"]
    fn a_ram_posts_the_hits_damage_with_its_push() {
        let kind = fake_goat();
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(0.5, 64.0, 0.5)));
            let mut goat = Mob::new(7, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            goat.attrs.attack_damage = 2.0;
            goat.ai.speed = 3.0;
            goat.extra.goat.ram_direction = Vec3::new(0.0, 0.0, 1.0);
            let mut damage = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            ram_tick(
                &mut goat,
                &mut Cx {
                    w: &w,
                    level: &mut damage.level(),
                    events: &mut events,
                },
            );
            assert!(matches!(
                events[0],
                MobEvent::DamagePlayer {
                    amount: 2.0,
                    kind: "minecraft:mob_attack_no_aggro",
                    ..
                }
            ));
            let push = events
                .iter()
                .find_map(|e| match e {
                    MobEvent::Knockback {
                        target: Who::Player,
                        power,
                        x,
                        z,
                        apply_blocking,
                        ..
                    } => Some((*power, *x, *z, *apply_blocking)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("the ram posts no push: {events:?}"));
            // clamp(3.0 * 1.65, 0.2, 3.0) * 2.5, and the hit's damage for the
            // victim's second `applyItemBlocking`.
            assert_eq!(push, (7.5, 0.0, 1.0, Some(2.0)));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `RamTarget.tick` takes the first of `getNearbyEntities` in list
    /// order: a mob inside the goat's box is rammed ahead of a player also
    /// inside it, not passed over for the player.
    #[test]
    #[ignore = "daily"]
    fn a_ram_hits_the_first_living_thing_in_the_box_not_the_player_first() {
        let kind = fake_goat();
        let mut pig_kind = fake_goat();
        std::sync::Arc::make_mut(&mut pig_kind).species = super::super::Species::Pig;
        let victim = Mob::new(9, pig_kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        let others = [victim.seen(None, &crate::items::Items::empty())];
        let ran = with_test_world(&others, |w, _| {
            let mut scene = w.clone();
            scene.player = Some(test_player(Vec3::new(0.5, 64.0, 0.5)));
            let goat = Mob::new(7, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            assert_eq!(
                rammed(&goat, &scene),
                Some(Target::Living(Who::Mob(9))),
                "the mob ahead of the player in the box takes the ram"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `GoatAi.RAM_TARGET_CONDITIONS`' selector refuses a target outside
    /// the world border (its box not within bounds): the charge passes
    /// over such a mob for the player inside, hits nothing when it is the
    /// only thing in the box, and the prepare phase picks neither it nor
    /// an armor stand outside.
    #[test]
    #[ignore = "daily"]
    fn a_ram_target_outside_the_world_border_is_passed_over() {
        use horizon_core::geometry::Aabb;
        let border =
            horizon_core::geometry::border::BorderGeometry::new([0.5, 0.5], 1.0, 29_999_984)
                .unwrap();
        let kind = fake_goat();
        let mut pig_kind = fake_goat();
        std::sync::Arc::make_mut(&mut pig_kind).species = super::super::Species::Pig;
        // Touching the goat at (0.5, 64, 0.5) but reaching past x = 1, the
        // border's east wall.
        let victim = Mob::new(9, pig_kind, Vec3::new(0.95, 64.0, 0.5), 0.0);
        let others = [victim.seen(None, &crate::items::Items::empty())];
        let ran = with_test_world(&others, |w, _| {
            let goat = Mob::new(7, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut scene = w.clone();
            scene.border = Some(&border);
            scene.player = Some(test_player(Vec3::new(0.5, 64.0, 0.5)));
            assert_eq!(
                rammed(&goat, &scene),
                Some(Target::Living(Who::Player)),
                "the mob outside the border is passed over"
            );
            scene.player = None;
            assert_eq!(rammed(&goat, &scene), None, "nothing inside takes the ram");
            // An armor stand outside the border is no prepare target either,
            // even with mobGriefing on.
            let bounds = Aabb::new(Vec3::new(0.25, 64.0, 6.25), Vec3::new(0.75, 65.975, 6.75));
            let stand = [(
                12,
                TargetInfo {
                    position: Vec3::new(0.5, 64.0, 6.5),
                    eye_y: 64.0 + 1.7775,
                    bounds,
                    hitbox: bounds,
                    alive: true,
                    can_be_seen_as_enemy: true,
                    is_player: false,
                    creative: false,
                    passenger: false,
                },
            )];
            let mut scene = w.clone();
            scene.border = Some(&border);
            scene.armor_stands = &stand;
            scene.mob_griefing = true;
            let mut goat = goat.clone();
            assert_eq!(
                nearest_target(&mut goat, &scene),
                None,
                "the stand outside the border is not picked"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `GoatAi.RAM_TARGET_CONDITIONS` takes an armor stand while `mobGriefing`
    /// is on: the goat picks a stand it sees, and a charge that reaches it
    /// pushes it (`RamTarget.tick`'s `knockback`) with no hurt, which
    /// `ArmorStand.hurtServer` refuses for `noAggroMobAttack`.
    #[test]
    #[ignore = "daily"]
    fn a_goat_rams_an_armor_stand_only_while_mob_griefing_is_on() {
        use horizon_core::geometry::Aabb;
        let kind = fake_goat();
        let stand = |x: f64, z: f64| {
            let bounds = Aabb::new(
                Vec3::new(x - 0.25, 64.0, z - 0.25),
                Vec3::new(x + 0.25, 65.975, z + 0.25),
            );
            TargetInfo {
                position: Vec3::new(x, 64.0, z),
                eye_y: 64.0 + 1.7775,
                bounds,
                hitbox: bounds,
                alive: true,
                can_be_seen_as_enemy: true,
                is_player: false,
                creative: false,
                passenger: false,
            }
        };
        let ran = with_test_world(&[], |w, _| {
            let far = [(12, stand(0.5, 6.5))];
            let mut scene = w.clone();
            scene.player = None;
            scene.armor_stands = &far;
            scene.mob_griefing = true;
            let mut goat = Mob::new(7, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            assert_eq!(
                nearest_target(&mut goat, &scene),
                Some(Target::Stand(12)),
                "the goat picks the stand it sees"
            );
            scene.mob_griefing = false;
            assert_eq!(nearest_target(&mut goat, &scene), None);

            let touching = [(12, stand(0.5, 0.5))];
            scene.armor_stands = &touching;
            goat.attrs.attack_damage = 2.0;
            goat.ai.speed = 3.0;
            goat.extra.goat.ram_direction = Vec3::new(0.0, 0.0, 1.0);
            let charge = |goat: &mut Mob, scene: &MobWorld| {
                let mut damage = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                ram_tick(
                    goat,
                    &mut Cx {
                        w: scene,
                        level: &mut damage.level(),
                        events: &mut events,
                    },
                );
                events
            };
            let events = charge(&mut goat, &scene);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, MobEvent::KnockbackArmorStand { .. })),
                "no stand is rammed with mobGriefing off: {events:?}"
            );
            scene.mob_griefing = true;
            let events = charge(&mut goat, &scene);
            let pushes: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::KnockbackArmorStand {
                        stand, power, x, z, ..
                    } => Some((*stand, *power, *x, *z)),
                    _ => None,
                })
                .collect();
            // clamp(3.0 * 1.65, 0.2, 3.0) * 2.5, unblocked.
            assert_eq!(pushes, [(12, 7.5, 0.0, 1.0)]);
            assert!(
                !events.iter().any(|e| matches!(
                    e,
                    MobEvent::AttackMob { .. } | MobEvent::DamagePlayer { .. }
                )),
                "the stand takes no hurt: {events:?}"
            );
            assert!(events.iter().any(|e| matches!(
                e,
                MobEvent::BoundSound {
                    sound: "entity.goat.ram_impact",
                    ..
                }
            )));
        });
        assert!(ran, "vanilla data is missing");
    }
}

#[cfg(test)]
#[path = "goat_ram_tests.rs"]
mod goat_ram_tests;

#[cfg(test)]
mod walk_look_tests {
    use super::*;
    use std::sync::Arc;

    fn goat() -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:goat".into();
        k.species = crate::mobs::Species::Goat;
        let mut m = Mob::new(7, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
        m.on_ground = true;
        m
    }

    /// `SetWalkTargetFromLookTarget.create(1.0, 3)`: a goat walks toward
    /// the player it looks at (within 6) while farther than 3 away, and
    /// stops the approach once within 3.
    #[test]
    #[ignore = "daily"]
    fn a_goat_walks_toward_the_player_it_looks_at() {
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
            let w = scenario(5.5);
            let mut m = goat();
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
            assert_eq!(m.ai.nav.speed_modifier, 1.0, "walks at 1.0");
            m.position = Vec3::new(4.5, 0.0, 0.5);
            assert!(!goal.can_continue(&mut m, &mut cx), "within 3: stop");
            m.position = Vec3::new(0.5, 0.0, 0.5);
            assert!(
                goal.can_continue(&mut m, &mut cx),
                "still approaching from 5"
            );
            // The player sidesteps: the walk re-targets to its new block.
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
            // Looking elsewhere: no walk starts, though the player is
            // visible 5 blocks away.
            let mut m = goat();
            m.ai.look.wanted = [1.5, 1.62, 0.5];
            m.ai.look.cooldown = 2;
            let mut goal = WalkToLookTarget { target_block: None };
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "the look target is not the player"
            );
            for player_x in [2.5, 3.6, 20.5] {
                let w = scenario(player_x);
                let mut m = goat();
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
        });
        assert!(ran, "vanilla data is missing");
    }
}
