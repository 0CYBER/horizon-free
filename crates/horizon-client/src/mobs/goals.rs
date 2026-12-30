//! Vanilla's `GoalSelector` (priorities, MOVE/LOOK/JUMP/TARGET control flags,
//! interruption) and the shared goals of `net.minecraft.world.entity.ai.goal`.
use super::{Mob, MobEvent, MobWorld, Seen, Species, Who, world::TargetInfo};
use horizon_core::{
    geometry::{Aabb, Vec3},
    jmath,
    random::RandomSource,
};
use std::sync::Arc;

pub const MOVE: u8 = 1;
pub const LOOK: u8 = 2;
pub const JUMP: u8 = 4;
pub const TARGET: u8 = 8;

/// The facts of a target one mob may take, as far as [`Mob::valid_target`]
/// reads them (arismoko/horizon#1175): another mob — what a tick's snapshot carries, or the
/// game's own state — or a player. One rule set; both the write handle and a
/// goal tick's view fill these from where they stand.
pub enum TargetFacts {
    /// A mob target: `asValidTarget`'s facts of it.
    Mob {
        id: u32,
        species: Species,
        alive: bool,
        /// `invulnerable_flag`, the flag `asValidTarget` refuses.
        invulnerable: bool,
        baby: bool,
    },
    /// A player target: its survival liveness, its `invulnerable` ability,
    /// the modes that cannot be attacked (creative, spectator) and its uuid.
    Player {
        alive: bool,
        invulnerable: bool,
        creative: bool,
        spectator: bool,
        uuid: [i32; 4],
    },
}

/// What goals may read and emit during a tick.
pub struct Cx<'a, 'w, 'l> {
    pub w: &'a MobWorld<'w>,
    /// The level: its random (`level.getRandom()`), for the draws vanilla's
    /// behaviours make from it rather than from the mob's own, and the damage hooks.
    pub level: &'a mut crate::health::DamageLevel<'l>,
    pub events: &'a mut Vec<MobEvent>,
}
pub trait Goal: std::fmt::Debug + Send + Sync {
    fn flags(&self) -> u8;
    /// A goal that draws its first start delay in its constructor (a schooling fish's
    /// `FollowFlockLeaderGoal`): the delay again, when the mob's random is seeded afterwards.
    fn set_start_delay(&mut self, _ticks: i32) {}
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool;
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.can_use(m, cx)
    }
    fn interruptable(&self) -> bool {
        true
    }
    fn start(&mut self, _m: &mut Mob, _cx: &mut Cx) {}
    fn stop(&mut self, _m: &mut Mob, _cx: &mut Cx) {}
    fn every_tick(&self) -> bool {
        false
    }
    fn tick(&mut self, _m: &mut Mob, _cx: &mut Cx) {}
    /// `RandomStrollGoal.trigger`: the goal's next `canUse` skips the
    /// interval's draw (only a stroll has one).
    fn trigger(&mut self) {}
    /// `GuardianAttackGoal.stop` triggers the guardian's `randomStrollGoal`
    /// when it stops; the selector is what holds the goals then, so it asks.
    fn strolls_on_stop(&self) -> bool {
        false
    }
    fn box_clone(&self) -> Box<dyn Goal>;
    /// The goal's name for debugging (`Goal.toString`).
    fn name(&self) -> &'static str {
        std::any::type_name::<Self>()
            .rsplit("::")
            .next()
            .unwrap_or("Goal")
    }
    /// `MeleeAttackGoal.attackInterval` of a `ZombieAttackGoal`, which
    /// `tools/test_entity_type_facts_parity.py` compares with vanilla's; `None`
    /// for any other goal.
    fn zombie_attack_interval(&self) -> Option<i32> {
        None
    }
    /// `RangedAttackGoal.stopWhenInRange()` of a ranged goal, which the same
    /// comparison reads; `None` for any other goal.
    fn stops_when_in_range(&self) -> Option<bool> {
        None
    }
}
impl Clone for Box<dyn Goal> {
    fn clone(&self) -> Self {
        self.box_clone()
    }
}
macro_rules! goal_clone {
    () => {
        fn box_clone(&self) -> Box<dyn crate::mobs::goals::Goal> {
            Box::new(self.clone())
        }
    };
}
pub(crate) use goal_clone;

/// Goal.reducedTickDelay
pub fn reduced(ticks: i32) -> i32 {
    (ticks + 1) / 2
}
fn adjusted(every_tick: bool, ticks: i32) -> i32 {
    if every_tick { ticks } else { reduced(ticks) }
}

#[derive(Clone, Debug)]
struct Wrapped {
    priority: i32,
    goal: Box<dyn Goal>,
    running: bool,
}
#[derive(Clone, Debug, Default)]
pub struct GoalSelector {
    goals: Vec<Wrapped>,
    locked: [Option<usize>; 4],
    pub disabled: u8,
}
impl GoalSelector {
    pub fn add(&mut self, priority: i32, goal: impl Goal + 'static) {
        self.add_boxed(priority, Box::new(goal));
    }
    /// `add` for a goal built at runtime (`Box<dyn Goal>`).
    pub fn add_boxed(&mut self, priority: i32, goal: Box<dyn Goal>) {
        self.goals.push(Wrapped {
            priority,
            goal,
            running: false,
        });
    }
    /// Room for `additional` more goals in one allocation, for a selector a
    /// registration is about to fill (a mob's construction): the pushes that
    /// follow then neither reallocate nor copy what is already there.
    pub fn reserve(&mut self, additional: usize) {
        self.goals.reserve(additional);
    }
    /// `Goal::set_start_delay` of the goal of this name.
    pub fn set_start_delay(&mut self, name: &str, ticks: i32) {
        for g in &mut self.goals {
            if g.goal.name() == name {
                g.goal.set_start_delay(ticks);
            }
        }
    }
    pub fn clear(&mut self) {
        self.goals.clear();
        self.locked = [None; 4];
    }
    pub fn running_names(&self) -> Vec<&'static str> {
        self.goals
            .iter()
            .filter(|g| g.running)
            .map(|g| g.goal.name())
            .collect()
    }
    /// Whether a goal of this name is registered, running or not.
    pub fn has(&self, name: &str) -> bool {
        self.goals.iter().any(|g| g.goal.name() == name)
    }
    pub fn is_running(&self, name: &str) -> bool {
        self.goals
            .iter()
            .any(|g| g.running && g.goal.name() == name)
    }
    /// The attack intervals of its zombie attack goals, in registration order (each
    /// goal's `zombie_attack_interval`).
    pub fn zombie_attack_intervals(&self) -> Vec<i32> {
        self.goals
            .iter()
            .filter_map(|g| g.goal.zombie_attack_interval())
            .collect()
    }
    /// Whether its ranged goals stop once in range, in registration order (each
    /// goal's `stops_when_in_range`).
    pub fn ranged_stops_when_in_range(&self) -> Vec<bool> {
        self.goals
            .iter()
            .filter_map(|g| g.goal.stops_when_in_range())
            .collect()
    }
    fn stop(&mut self, i: usize, m: &mut Mob, cx: &mut Cx) {
        if self.goals[i].running {
            self.goals[i].running = false;
            self.goals[i].goal.stop(m, cx);
            if self.goals[i].goal.strolls_on_stop() {
                self.trigger_stroll();
            }
        }
    }
    /// `RandomStrollGoal.trigger` of the mob's stroll goals: the guardian's
    /// attack goal asks for one when its beam ends, and its hurt too.
    pub fn trigger_stroll(&mut self) {
        for g in &mut self.goals {
            g.goal.trigger();
        }
    }
    /// GoalSelector.tick
    pub fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        for i in 0..self.goals.len() {
            if self.goals[i].running
                && (self.goals[i].goal.flags() & self.disabled != 0
                    || !self.goals[i].goal.can_continue(m, cx))
            {
                self.stop(i, m, cx);
            }
        }
        for slot in &mut self.locked {
            if slot.is_some_and(|i| !self.goals[i].running) {
                *slot = None;
            }
        }
        for i in 0..self.goals.len() {
            let flags = self.goals[i].goal.flags();
            if self.goals[i].running || flags & self.disabled != 0 {
                continue;
            }
            let replaceable =
                (0..4)
                    .filter(|b| flags & (1 << b) != 0)
                    .all(|b| match self.locked[b] {
                        None => true,
                        Some(j) => {
                            self.goals[j].goal.interruptable()
                                && self.goals[i].priority < self.goals[j].priority
                        }
                    });
            if !replaceable || !self.goals[i].goal.can_use(m, cx) {
                continue;
            }
            for b in 0..4 {
                if flags & (1 << b) != 0 {
                    if let Some(j) = self.locked[b] {
                        self.stop(j, m, cx);
                    }
                    self.locked[b] = Some(i);
                }
            }
            if !self.goals[i].running {
                self.goals[i].running = true;
                self.goals[i].goal.start(m, cx);
            }
        }
        self.tick_running(m, cx, true);
    }
    pub fn tick_running(&mut self, m: &mut Mob, cx: &mut Cx, force: bool) {
        for g in &mut self.goals {
            if g.running && (force || g.goal.every_tick()) {
                g.goal.tick(m, cx);
            }
        }
    }
    pub fn stop_all(&mut self, m: &mut Mob, cx: &mut Cx) {
        for i in 0..self.goals.len() {
            self.stop(i, m, cx);
        }
        self.locked = [None; 4];
    }
    /// `GoalSelector.removeAllGoals(predicate)`: every goal `predicate`
    /// picks goes, a running one stopped first (`removeGoal` stops it), and
    /// the flag locks it held move with the list. How many went.
    pub fn remove_all(
        &mut self,
        predicate: impl Fn(&dyn Goal) -> bool,
        m: &mut Mob,
        cx: &mut Cx,
    ) -> usize {
        let mut removed = 0;
        let mut i = 0;
        while i < self.goals.len() {
            if predicate(&*self.goals[i].goal) {
                self.stop(i, m, cx);
                self.goals.remove(i);
                removed += 1;
                for slot in &mut self.locked {
                    match *slot {
                        Some(j) if j == i => *slot = None,
                        Some(j) if j > i => *slot = Some(j - 1),
                        _ => {}
                    }
                }
            } else {
                i += 1;
            }
        }
        removed
    }
    /// Every goal as (priority, name, running), in registration order.
    pub fn entries(&self) -> impl Iterator<Item = (i32, &'static str, bool)> + '_ {
        self.goals
            .iter()
            .map(|g| (g.priority, g.goal.name(), g.running))
    }
}

// --- random positions (DefaultRandomPos / LandRandomPos / RandomPos) -------

/// RandomPos.moveUpToAboveSolid: out of the solid blocks, then up to
/// `above` more blocks of air.
fn move_up_to_above_solid(w: &MobWorld, mut p: [i32; 3], above: i32) -> [i32; 3] {
    if !w.solid(p[0], p[1], p[2]) {
        return p;
    }
    p[1] += 1;
    while p[1] < w.world.top_y() && w.solid(p[0], p[1], p[2]) {
        p[1] += 1;
    }
    let first = p[1];
    while p[1] < w.world.top_y() && p[1] - first < above {
        p[1] += 1;
        if w.solid(p[0], p[1], p[2]) {
            p[1] -= 1;
            break;
        }
    }
    p
}
/// `Mob.isWithinHome(BlockPos)`: `Vec3i.distSqr` in doubles, so no
/// coordinate pair overflows, against the radius squared as a Java `int`
/// (which wraps past 46 340, as vanilla's does).
pub fn within_home(c: [i32; 3], r: i32, p: [i32; 3]) -> bool {
    let d = |i: usize| f64::from(c[i]) - f64::from(p[i]);
    d(0) * d(0) + d(1) * d(1) + d(2) * d(2) < f64::from(r.wrapping_mul(r))
}

impl Mob {
    /// PathfinderMob.getWalkTargetValue.
    pub fn walk_target_value(&self, w: &MobWorld, p: [i32; 3]) -> f32 {
        super::ai::walk_target_value(self, w, p)
    }
    fn random_direction(&mut self, h: i32, v: i32) -> [i32; 3] {
        let x = self.random.next_int_bound(2 * h + 1).unwrap_or(0) - h;
        let y = self.random.next_int_bound(2 * v + 1).unwrap_or(0) - v;
        let z = self.random.next_int_bound(2 * h + 1).unwrap_or(0) - h;
        [x, y, z]
    }
    fn random_direction_within(
        &mut self,
        min: f64,
        max: f64,
        v: i32,
        fly_height: i32,
        xd: f64,
        zd: f64,
        max_rad: f64,
    ) -> Option<[i32; 3]> {
        let center =
            horizon_core::geometry::trig::atan2(zd, xd) - f64::from(std::f32::consts::FRAC_PI_2);
        let yrad = center + f64::from(2.0 * self.random.next_float() - 1.0) * max_rad;
        let dist = (min + self.random.next_double().sqrt() * (max - min))
            * f64::from(std::f32::consts::SQRT_2);
        let xt = -dist * jmath::sin(yrad);
        let zt = dist * jmath::cos(yrad);
        if xt.abs() > max || zt.abs() > max {
            return None;
        }
        let yt = self.random.next_int_bound(2 * v + 1).unwrap_or(0) - v + fly_height;
        Some([xt.floor() as i32, yt, zt.floor() as i32])
    }
    /// RandomPos.generateRandomPosTowardDirection: a mob with a home leans
    /// half the distance back toward it.
    fn toward(&mut self, h: f64, d: [i32; 3]) -> [i32; 3] {
        let (mut xt, mut zt) = (f64::from(d[0]), f64::from(d[2]));
        if let Some((c, _)) = self.ai.home
            && h > 1.0
        {
            if self.position.x > f64::from(c[0]) {
                xt -= self.random.next_double() * h / 2.0;
            } else {
                xt += self.random.next_double() * h / 2.0;
            }
            if self.position.z > f64::from(c[2]) {
                zt -= self.random.next_double() * h / 2.0;
            } else {
                zt += self.random.next_double() * h / 2.0;
            }
        }
        [
            (xt + self.position.x).floor() as i32,
            (f64::from(d[1]) + self.position.y).floor() as i32,
            (zt + self.position.z).floor() as i32,
        ]
    }
    /// `GoalUtils.isRestricted(mobRestricted(mob, h), mob, pos)`: a mob
    /// near its home keeps the positions it picks within it.
    pub fn restricted(&self, h: f64, p: [i32; 3]) -> bool {
        let Some((c, r)) = self.ai.home else {
            return false;
        };
        let near = {
            let d = |i: usize, v: f64| f64::from(c[i]) + 0.5 - v;
            let (x, y, z) = (
                d(0, self.position.x),
                d(1, self.position.y),
                d(2, self.position.z),
            );
            let reach = f64::from(r) + h + 1.0;
            x * x + y * y + z * z < reach * reach
        };
        near && !within_home(c, r, p)
    }
    fn default_check(&self, w: &MobWorld, h: f64, p: [i32; 3]) -> bool {
        if p[1] < w.world.bottom_y()
            || p[1] >= w.world.top_y()
            || self.restricted(h, p)
            || !self.stable_destination(w, p)
        {
            return false;
        }
        let state = w.world.block(p[0], p[1], p[2]);
        self.malus(w.path_type_static_with_state(p[0], p[1], p[2], state)) == 0.0
    }
    /// Ten attempts at a random spot, the best walk-target value winning.
    /// `generate` makes each attempt (its RNG draws, in vanilla's order);
    /// `validate` reads the blocks for it. Once a candidate reaches the
    /// mob's walk-target ceiling no later candidate can beat it — a tie
    /// keeps the earlier spot — so when `skip_after_ceiling` holds the
    /// remaining attempts only generate: the same draws, no block reads.
    /// A `validate` that draws between its checks (the hover height) must
    /// pass `false`, so its attempts still draw as vanilla's do.
    fn pick_best(
        &mut self,
        w: &MobWorld,
        mut generate: impl FnMut(&mut Self) -> Option<[i32; 3]>,
        mut validate: impl FnMut(&mut Self, &MobWorld, [i32; 3]) -> Option<[i32; 3]>,
        skip_after_ceiling: bool,
    ) -> Option<[f64; 3]> {
        let ceiling = if skip_after_ceiling {
            f64::from(super::ai::walk_target_ceiling(self, w).unwrap_or(f32::INFINITY))
        } else {
            f64::INFINITY
        };
        let mut best: Option<[i32; 3]> = None;
        let mut best_weight = f64::NEG_INFINITY;
        for _ in 0..10 {
            let raw = generate(self);
            if best_weight >= ceiling {
                continue;
            }
            let Some(p) = raw.and_then(|r| validate(self, w, r)) else {
                continue;
            };
            let v = f64::from(self.walk_target_value(w, p));
            if v > best_weight {
                best_weight = v;
                best = Some(p);
            }
        }
        best.map(|p| {
            [
                f64::from(p[0]) + 0.5,
                f64::from(p[1]),
                f64::from(p[2]) + 0.5,
            ]
        })
    }
    /// DefaultRandomPos.getPos
    pub fn default_random_pos(&mut self, w: &MobWorld, h: i32, v: i32) -> Option<[f64; 3]> {
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction(h, v);
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| m.default_check(w, f64::from(h), p).then_some(p),
            true,
        )
    }
    /// DefaultRandomPos.getPosAway
    pub fn default_random_pos_away(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        away: [f64; 3],
    ) -> Option<[f64; 3]> {
        let (xd, zd) = (self.position.x - away[0], self.position.z - away[2]);
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction_within(
                    0.0,
                    f64::from(h),
                    v,
                    0,
                    xd,
                    zd,
                    std::f64::consts::FRAC_PI_2,
                )?;
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| m.default_check(w, f64::from(h), p).then_some(p),
            true,
        )
    }
    /// DefaultRandomPos.getPosTowards
    pub fn default_random_pos_towards(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        to: [f64; 3],
        max_rad: f64,
    ) -> Option<[f64; 3]> {
        let (xd, zd) = (to[0] - self.position.x, to[2] - self.position.z);
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction_within(0.0, f64::from(h), v, 0, xd, zd, max_rad)?;
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| m.default_check(w, f64::from(h), p).then_some(p),
            true,
        )
    }
    fn land_up_out_of_solid(&self, w: &MobWorld, mut p: [i32; 3]) -> Option<[i32; 3]> {
        // The state at each stepped cell is fetched once and kept: the cell
        // the climb stops on answers the water and malus checks below.
        let mut state = w.world.block(p[0], p[1], p[2]);
        if w.data.state(state).flags & super::data::SOLID != 0 {
            p[1] += 1;
            state = w.world.block(p[0], p[1], p[2]);
            while p[1] < w.world.top_y() && w.data.state(state).flags & super::data::SOLID != 0 {
                p[1] += 1;
                state = w.world.block(p[0], p[1], p[2]);
            }
        }
        let water = w.facts.get(state).fluid == crate::blocks::Fluid::Water;
        (!water && self.malus(w.path_type_static_with_state(p[0], p[1], p[2], state)) == 0.0)
            .then_some(p)
    }
    /// Where the mob stands and looks (`getViewVector(1)`: its head's pitch and yaw), as a
    /// hit's [`crate::health::Victim`].
    pub fn victim(&self) -> crate::health::Victim {
        let view = horizon_world::view_direction::view_vector(self.head_pitch, self.head_yaw);
        crate::health::Victim {
            position: [self.position.x, self.position.y, self.position.z],
            view: [view.x, view.y, view.z],
        }
    }
    /// `Entity.getViewVector(0)`: `calculateViewVector(xRotO, yHeadRotO)`.
    pub fn view_vector(&self) -> [f64; 3] {
        use horizon_core::geometry::trig::Mth;
        let to_rad = std::f32::consts::PI / 180.0;
        let x = self.previous_head_pitch * to_rad;
        // LivingEntity.getViewYRot(0): the head's yaw of the last tick.
        let y = -self.previous_head_yaw * to_rad;
        let (y_cos, y_sin, x_cos, x_sin) = (y.mcos(), y.msin(), x.mcos(), x.msin());
        [
            f64::from(y_sin * x_cos),
            f64::from(-x_sin),
            f64::from(y_cos * x_cos),
        ]
    }
    /// `Entity.getLookAngle`: `calculateViewVector(xRot, yRot)`, the facing
    /// of the body (`getHeadLookAngle` is the one with the head's yaw).
    pub fn look_angle(&self) -> [f64; 3] {
        use horizon_core::geometry::trig::Mth;
        let to_rad = std::f32::consts::PI / 180.0;
        let x = self.head_pitch * to_rad;
        let y = -self.yaw * to_rad;
        let (y_cos, y_sin, x_cos, x_sin) = (y.mcos(), y.msin(), x.mcos(), x.msin());
        [
            f64::from(y_sin * x_cos),
            f64::from(-x_sin),
            f64::from(y_cos * x_cos),
        ]
    }
    /// AirAndWaterRandomPos.getPos: within the radians of a direction, kept
    /// near home, moved up out of solid blocks and free of path maluses.
    pub fn air_and_water_random_pos(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        fly_height: i32,
        xd: f64,
        zd: f64,
    ) -> Option<[f64; 3]> {
        // Every caller passes `(float) (Math.PI / 2)`.
        let max_rad = f64::from(std::f32::consts::FRAC_PI_2);
        self.pick_best(
            w,
            |m| {
                let d =
                    m.random_direction_within(0.0, f64::from(h), v, fly_height, xd, zd, max_rad)?;
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| m.air_and_water_validate(w, h, p),
            true,
        )
    }
    /// AirAndWaterRandomPos.generateRandomPos's checks on a generated spot:
    /// inside the build height, within home, moved up out of solid blocks
    /// and free of path maluses. The state of the cell the climb stops on
    /// answers the malus check, fetched once.
    fn air_and_water_validate(
        &mut self,
        w: &MobWorld,
        h: i32,
        mut p: [i32; 3],
    ) -> Option<[i32; 3]> {
        if p[1] < w.world.bottom_y() || p[1] >= w.world.top_y() || self.restricted(f64::from(h), p)
        {
            return None;
        }
        // RandomPos.moveUpOutOfSolid
        let mut state = w.world.block(p[0], p[1], p[2]);
        if w.data.state(state).flags & super::data::SOLID != 0 {
            p[1] += 1;
            state = w.world.block(p[0], p[1], p[2]);
            while p[1] < w.world.top_y() && w.data.state(state).flags & super::data::SOLID != 0 {
                p[1] += 1;
                state = w.world.block(p[0], p[1], p[2]);
            }
        }
        (self.malus(w.path_type_static_with_state(p[0], p[1], p[2], state)) == 0.0).then_some(p)
    }
    /// AirRandomPos.getPosTowards: an AirAndWaterRandomPos towards a point,
    /// out of water.
    pub fn air_random_pos_towards(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        fly_height: i32,
        to: [f64; 3],
        max_rad: f64,
    ) -> Option<[f64; 3]> {
        let (xd, zd) = (to[0] - self.position.x, to[2] - self.position.z);
        self.pick_best(
            w,
            |m| {
                let d =
                    m.random_direction_within(0.0, f64::from(h), v, fly_height, xd, zd, max_rad)?;
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| {
                let p = m.air_and_water_validate(w, h, p)?;
                (w.fluid(p[0], p[1], p[2]) != crate::blocks::Fluid::Water).then_some(p)
            },
            true,
        )
    }
    /// HoverRandomPos.getPos: a stable spot within the radians of a
    /// direction, raised a random `hover_min..=hover_max` blocks above the
    /// solid ground it is in, out of water and free of path maluses.
    pub fn hover_random_pos(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        xd: f64,
        zd: f64,
        max_rad: f64,
        hover_max: i32,
        hover_min: i32,
    ) -> Option<[f64; 3]> {
        // No ceiling skip: the height draw sits between this validate's
        // checks, so every attempt must validate — and draw — as vanilla's.
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction_within(0.0, f64::from(h), v, 0, xd, zd, max_rad)?;
                // LandRandomPos.generateRandomPosTowardDirection
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| {
                if p[1] < w.world.bottom_y()
                    || p[1] >= w.world.top_y()
                    || m.restricted(f64::from(h), p)
                    || !m.stable_destination(w, p)
                {
                    return None;
                }
                let above = m
                    .random
                    .next_int_bound(hover_max - hover_min + 1)
                    .unwrap_or(0)
                    + hover_min;
                let p = move_up_to_above_solid(w, p, above);
                let water = w.fluid(p[0], p[1], p[2]) == crate::blocks::Fluid::Water;
                (!water && m.malus(w.path_type_static(p[0], p[1], p[2])) == 0.0).then_some(p)
            },
            false,
        )
    }
    /// `WaterAvoidingRandomFlyingGoal.getPosition`: a hover spot ahead, else
    /// any air or water spot ahead.
    pub fn flying_stroll_pos(&mut self, w: &MobWorld) -> Option<[f64; 3]> {
        let [xd, _, zd] = self.view_vector();
        let max_rad = f64::from(std::f32::consts::FRAC_PI_2);
        self.hover_random_pos(w, 8, 7, xd, zd, max_rad, 3, 1)
            .or_else(|| self.air_and_water_random_pos(w, 8, 4, -2, xd, zd))
    }
    /// LandRandomPos.getPos
    pub fn land_random_pos(&mut self, w: &MobWorld, h: i32, v: i32) -> Option<[f64; 3]> {
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction(h, v);
                Some(m.toward(f64::from(h), d))
            },
            |m, w, p| {
                if p[1] < w.world.bottom_y()
                    || p[1] >= w.world.top_y()
                    || m.restricted(f64::from(h), p)
                    || !m.stable_destination(w, p)
                {
                    return None;
                }
                m.land_up_out_of_solid(w, p)
            },
            true,
        )
    }
    /// LandRandomPos.getPos(mob, h, v, scorer): the best of ten by `score`.
    pub fn land_random_pos_scored(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        score: impl Fn([i32; 3]) -> f64,
    ) -> Option<[f64; 3]> {
        let mut best: Option<[i32; 3]> = None;
        let mut best_weight = f64::NEG_INFINITY;
        for _ in 0..10 {
            let d = self.random_direction(h, v);
            let p = self.toward(f64::from(h), d);
            if p[1] < w.world.bottom_y()
                || p[1] >= w.world.top_y()
                || self.restricted(f64::from(h), p)
                || !self.stable_destination(w, p)
            {
                continue;
            }
            if let Some(p) = self.land_up_out_of_solid(w, p) {
                let v = score(p);
                if v > best_weight {
                    best_weight = v;
                    best = Some(p);
                }
            }
        }
        best.map(|p| {
            [
                f64::from(p[0]) + 0.5,
                f64::from(p[1]),
                f64::from(p[2]) + 0.5,
            ]
        })
    }
    /// `LandRandomPos.getPosAway`: a spot away from `away`, the best of ten tries.
    pub fn land_random_pos_away(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        away: [f64; 3],
    ) -> Option<[f64; 3]> {
        self.land_random_pos_away_between(w, 0.0, f64::from(h), v, away)
    }
    /// `LandRandomPos.getPosAway(mob, minHorizontalDist, maxHorizontalDist, verticalDist, avoidPos)`.
    pub fn land_random_pos_away_between(
        &mut self,
        w: &MobWorld,
        min_h: f64,
        max_h: f64,
        v: i32,
        away: [f64; 3],
    ) -> Option<[f64; 3]> {
        let (mut xd, mut zd) = (self.position.x - away[0], self.position.z - away[2]);
        if xd == 0.0 && zd == 0.0 {
            xd = self.random.next_double() - 0.5;
            zd = self.random.next_double() - 0.5;
        }
        self.land_pos_in_direction(w, min_h, max_h, v, xd, zd)
    }
    /// `LandRandomPos.getPosTowards`: a spot within a quarter turn of the
    /// way to `to`, the best of ten tries.
    pub fn land_random_pos_towards(
        &mut self,
        w: &MobWorld,
        h: i32,
        v: i32,
        to: [f64; 3],
    ) -> Option<[f64; 3]> {
        let (xd, zd) = (to[0] - self.position.x, to[2] - self.position.z);
        self.land_pos_in_direction(w, 0.0, f64::from(h), v, xd, zd)
    }
    /// `LandRandomPos.getPosInDirection`: ten tries within a quarter turn
    /// (`(float) (Math.PI / 2)`) of the direction `(xd, zd)`.
    fn land_pos_in_direction(
        &mut self,
        w: &MobWorld,
        min_h: f64,
        max_h: f64,
        v: i32,
        xd: f64,
        zd: f64,
    ) -> Option<[f64; 3]> {
        self.pick_best(
            w,
            |m| {
                let d = m.random_direction_within(
                    min_h,
                    max_h,
                    v,
                    0,
                    xd,
                    zd,
                    f64::from(std::f32::consts::FRAC_PI_2),
                )?;
                Some(m.toward(max_h, d))
            },
            |m, w, p| {
                if p[1] < w.world.bottom_y()
                    || p[1] >= w.world.top_y()
                    || m.restricted(max_h, p)
                    || !m.stable_destination(w, p)
                {
                    return None;
                }
                m.land_up_out_of_solid(w, p)
            },
            true,
        )
    }
    pub fn target_info(&self, w: &MobWorld) -> Option<TargetInfo> {
        self.ai.target.and_then(|t| w.target_info(t))
    }
    /// Sensing.hasLineOfSight (cached per tick in vanilla).
    pub fn sees(&mut self, w: &MobWorld, who: Who) -> bool {
        if let Some(v) = self.ai.seen_cache.iter().find(|(k, _)| *k == who) {
            return v.1;
        }
        // Vanilla caches both outcomes for the tick (seen/unseen sets,
        // cleared by Sensing.tick, mirrored by the seen_cache clear in the
        // mob tick): an absent target and a blind ravager cache false here
        // too, instead of re-resolving the target on every call.
        let v = match w.target_info(who).filter(|_| !super::ravager::blind(self)) {
            Some(t) => {
                let eye = Vec3::new(self.position.x, self.eye_y(), self.position.z);
                w.line_of_sight_for(
                    Some(self.position.y),
                    eye,
                    Vec3::new(t.position.x, t.eye_y, t.position.z),
                )
            }
            None => false,
        };
        self.ai.seen_cache.push((who, v));
        v
    }
    /// Mob.isWithinMeleeAttackRange: the box inflated by sqrt(2.04) - 0.6, or
    /// for an active item with `attack_range` (the spears) by its
    /// `effectiveMaxRange` for a mob (`max_reach * mob_factor`), and not
    /// within its `effectiveMinRange` (`min_reach * mob_factor`).
    pub fn within_melee_range(&self, w: &MobWorld, t: &TargetInfo) -> bool {
        self.melee_reaches(w, t.hitbox)
    }
    /// [`Self::within_melee_range`] for a target's box (`getHitbox`).
    pub fn melee_reaches(&self, w: &MobWorld, target: Aabb) -> bool {
        // getVehicle().getBoundingBox() now: a mob vehicle's box as the
        // snapshot has it after its own tick, else the box positionRider
        // left for this same vehicle (a boat, a minecart, primed TNT).
        let vehicle = self.extra.mount.and_then(|v| {
            w.seen(v)
                .map(|s| s.bounds)
                .or_else(|| self.extra.seat.filter(|s| s.0 == v).map(|s| s.2))
        });
        self.melee_reaches_beside(vehicle, target)
    }
    /// [`Self::melee_reaches`] with the vehicle's box given.
    pub fn melee_reaches_beside(&self, vehicle: Option<Aabb>, target: Aabb) -> bool {
        let (max, min) = match self.active_attack_range() {
            Some((max, min)) => (f64::from(max), f64::from(min)),
            None => (2.04f32.sqrt() as f64 - 0.6, 0.0),
        };
        let reaches = |range: f64| self.attack_box(range, vehicle).intersects(target);
        reaches(max) && (min <= 0.0 || !reaches(min))
    }
    /// The active item's `attack_range` for a mob: `effectiveMaxRange` and
    /// `effectiveMinRange` (`max_reach` and `min_reach` times `mob_factor`).
    /// A patch on the held stack wins (`!minecraft:attack_range` removes it;
    /// the codec's defaults are 0, 3 and a factor of 1); else the spears'.
    fn active_attack_range(&self) -> Option<(f32, f32)> {
        let item = self.active_item()?;
        let patch = (self.extra.main_hand_id() == Some(item))
            .then(|| self.extra.main_hand_stack().and_then(|s| s.data()))
            .flatten();
        if patch.is_some_and(|d| d.other("!minecraft:attack_range").is_some()) {
            return None;
        }
        if let Some(range) = patch.and_then(|d| d.other("minecraft:attack_range")) {
            let float = |key: &str, default: f32| match range.get(key) {
                Some(horizon_core::nbt::Tag::Float(bits)) => f32::from_bits(*bits),
                Some(horizon_core::nbt::Tag::Double(bits)) => f64::from_bits(*bits) as f32,
                Some(horizon_core::nbt::Tag::Int(v)) => *v as f32,
                _ => default,
            };
            let factor = float("mob_factor", 1.0);
            return Some((
                float("max_reach", 3.0) * factor,
                float("min_reach", 0.0) * factor,
            ));
        }
        crate::spear::Kinetic::of(item).map(|_| {
            let r = &crate::spear::REACH;
            (r.max * r.mob_factor, r.min * r.mob_factor)
        })
    }
    /// `LivingEntity.getActiveItem`: the item being used, else the main hand's.
    pub fn active_item(&self) -> Option<&str> {
        if super::spear_use::is_using_item(self) && self.extra.using_off_hand {
            self.extra.off_hand_id()
        } else {
            self.extra.main_hand_id()
        }
    }
    /// Whether the species is a `TamableAnimal` (not the horses and llamas,
    /// which are tamed another way).
    pub fn is_tamable_animal(&self) -> bool {
        matches!(
            self.species(),
            Species::Wolf
                | Species::Cat
                | Species::Parrot
                | Species::Nautilus
                | Species::ZombieNautilus
        )
    }
    /// A `TamableAnimal` or an `AbstractHorse` (camels and llamas too): the
    /// mobs `isTame` (`isTamed`) and an owner belong to. An allay's liked
    /// player is kept as an owner but is not one.
    pub fn is_tamable(&self) -> bool {
        self.is_tamable_animal() || super::equine::is_equine(self.species())
    }
    /// Whether this mob sits, by its own vanilla test: `Panda.isSitting`,
    /// `Camel.isCamelSitting` (camel and camel husk), `Fox.isSitting`, and
    /// `TamableAnimal.isInSittingPose` (wolf, cat, parrot, nautilus, zombie
    /// nautilus). `None` for species with no sitting test of their own.
    pub fn sitting(&self) -> Option<bool> {
        match self.species() {
            Species::Fox => Some(super::fox::flag(self, super::fox::SITTING)),
            Species::Panda => Some(super::panda::is_sitting(self)),
            Species::Camel | Species::CamelHusk => Some(super::camel::sitting(self)),
            _ if self.is_tamable_animal() => Some(self.extra.sitting_pose),
            _ => None,
        }
    }
    /// `IronGolem.isPlayerCreated`: a golem a player built, which
    /// `IronGolem.canAttack` never lets attack a player.
    pub fn built_by_player(&self) -> bool {
        self.species() == Species::IronGolem && self.extra.player_created
    }
    /// `canAttack` for the player: a golem a player built never attacks
    /// players (`IronGolem.canAttack`), and a pet never attacks its owner
    /// (`TamableAnimal.canAttack`: `isOwnedBy`). In Peaceful nothing attacks a
    /// player (`LivingEntity.canAttack`, `TargetingConditions.test`: combat
    /// conditions fail when the difficulty is PEACEFUL).
    pub fn spares_players(&self, w: &MobWorld) -> bool {
        (w.difficulty.base == 0 && w.selected_player().is_some())
            || self.built_by_player()
            || (self.is_tamable_animal()
                && self.extra.tame
                && w.selected_player()
                    .is_some_and(|p| super::tame::owned_by(self.extra.owner, p.uuid)))
    }
    /// `canAttack` of any target: the player rules above, and
    /// `IronGolem.canAttack`'s refusal of creepers. The callers check that
    /// the target is alive and can be seen as an enemy.
    pub fn spares_target(&self, w: &MobWorld, who: Who) -> bool {
        // Dolphin.canAttack: a baby dolphin attacks nobody, so whatever hurt it
        // is never taken as its target.
        if self.species() == Species::Dolphin && self.is_baby() {
            return true;
        }
        match who {
            Who::Player => self.spares_players(w),
            Who::Mob(id) => {
                // `Mob.canAttack` refuses a Ghast for every mob (`refuses_attack_type`), and a mod can
                // switch a mob out of every selector (`BehaviourFlags::untargetable`).
                w.seen(id).is_some_and(|s| {
                    !s.targetable || refuses_attack_type(self.species(), s.species)
                })
            }
        }
    }
    /// The setter's own refusal (arismoko/horizon#1175), one rule both the write handle and
    /// a goal tick's `set_target` ask: a brain-backed species' target is its
    /// brain's to write (`getTarget` overrides it, arismoko/horizon#934). The read path does
    /// not ask this — it reads a brain's own target back.
    pub fn refuses_set_target(&self) -> bool {
        super::ai::brain_target(self).is_some()
    }
    /// Apply an AI target change after listeners have had a chance to alter it.
    pub fn set_ai_target(&mut self, w: &MobWorld, target: Option<Who>) -> super::TargetChange {
        let is_brain = super::ai::brain_target(self).is_some();
        let change = w.change_target(self, is_brain, target);
        if let super::TargetChange::Set(target) = change {
            self.set_target(target);
        }
        change
    }
    /// `Mob.asValidTarget` and the modeled `canAttack` overrides over the
    /// target's facts (arismoko/horizon#1175): one rule set both the write handle and a goal
    /// tick's view ask — the facts of the target, not where they were read.
    /// The warden's own override (`Warden.canTargetEntity`) reads the
    /// scoreboard and the world border, so the write handle answers it around
    /// this; a goal tick refuses the brain-backed warden before it.
    pub fn valid_target(&self, w: &MobWorld, target: &TargetFacts) -> bool {
        match target {
            TargetFacts::Mob {
                id,
                species,
                alive,
                invulnerable,
                baby,
            } => {
                // `asValidTarget`: dead, invulnerable and ghast targets never
                // store.
                if !*alive || *invulnerable || *species == Species::Ghast {
                    return false;
                }
                // Breeze.canAttack names only an iron golem.
                if self.species() == Species::Breeze && *species != Species::IronGolem {
                    return false;
                }
                // Illager.canAttack spares a baby villager or trader.
                if matches!(
                    self.species(),
                    Species::Evoker | Species::Vindicator | Species::Illusioner | Species::Pillager
                ) && matches!(*species, Species::Villager | Species::WanderingTrader)
                    && *baby
                {
                    return false;
                }
                // Creeper.canAttack never names a goat.
                if self.species() == Species::Creeper && *species == Species::Goat {
                    return false;
                }
                !self.spares_target(w, Who::Mob(*id))
            }
            TargetFacts::Player {
                alive,
                invulnerable,
                creative,
                spectator,
                uuid,
            } => {
                // The player rules the write handle always asked: a target
                // that cannot fight, Peaceful, a player-built golem, and a
                // pet never attacking its owner.
                *alive
                    && !*invulnerable
                    && !*creative
                    && !*spectator
                    && w.difficulty.base != 0
                    && !self.built_by_player()
                    && !(self.is_tamable_animal()
                        && self.extra.tame
                        && super::tame::owned_by(self.extra.owner, *uuid))
                    && !(self.species() == Species::Dolphin && self.is_baby())
            }
        }
    }
    /// TargetingConditions.forCombat().test for the player: alive, not
    /// creative or invulnerable (the ability, the `Invulnerable` flag or its
    /// window, as `PlayerView.invulnerable` folds them), within range scaled
    /// by visibility, optionally visible.
    pub fn can_target_player(&mut self, w: &MobWorld, range: f64, check_sight: bool) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        if self.spares_players(w) {
            return false;
        }
        // TargetingConditions.isCombat: never an ally or a hidden player.
        if p.creative || p.invulnerable || p.hidden || p.allies.contains(&self.id) {
            return false;
        }
        self.player_in_range(w, range, check_sight, true)
    }
    /// forCombat().ignoreInvisibilityTesting() for the player: the check for
    /// a target the mob already has, which ignores the visibility scaling.
    pub fn can_keep_target_player(&mut self, w: &MobWorld, range: f64) -> bool {
        self.can_target_player_ignoring_visibility(w, range, true)
    }
    /// forCombat().ignoreInvisibilityTesting() for the player, with the
    /// line-of-sight test optional (the `*_IGNORE_LINE_OF_SIGHT` conditions
    /// drop it): alive, not creative, within the unscaled range.
    pub fn can_target_player_ignoring_visibility(
        &mut self,
        w: &MobWorld,
        range: f64,
        check_sight: bool,
    ) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        if self.spares_players(w) {
            return false;
        }
        if p.creative || p.hidden || p.allies.contains(&self.id) {
            return false;
        }
        self.player_in_range(w, range, check_sight, false)
    }
    /// TargetingConditions.forNonCombat().range(range).test for the player
    /// (seen by anyone, within range scaled by visibility, in sight).
    pub fn can_see_player(&mut self, w: &MobWorld, range: f64) -> bool {
        self.player_in_range(w, range, true, true)
    }
    /// forNonCombat().ignoreInvisibilityTesting() for the player: a target
    /// the mob already has (`Sensor.isEntityTargetable`'s attack-target
    /// arm), seen by anyone within the unscaled range, in sight.
    pub fn can_see_player_ignoring_visibility(&mut self, w: &MobWorld, range: f64) -> bool {
        self.player_in_range(w, range, true, false)
    }
    /// `TargetingConditions.forNonCombat().range(range).ignoreLineOfSight()`
    /// for the player (still scaled by visibility).
    pub fn can_see_player_through_walls(&mut self, w: &MobWorld, range: f64) -> bool {
        self.player_in_range(w, range, false, true)
    }
    /// `scale` is `TargetingConditions.testInvisible`: scale the range by
    /// the player's visibility.
    fn player_in_range(
        &mut self,
        w: &MobWorld,
        range: f64,
        check_sight: bool,
        scale: bool,
    ) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        if !p.alive || p.spectator || p.hidden {
            return false;
        }
        // LivingEntity.getVisibilityPercent
        let visibility = if scale {
            w.player_visibility(p, self.id, p.visibility_percent(&self.kind.id))
        } else {
            1.0
        };
        let dist = (range * visibility).max(2.0);
        if self.distance_sqr(p.position) > dist * dist {
            return false;
        }
        !check_sight || self.sees(w, Who::Player)
    }
}

// --- goals ---------------------------------------------------------------

/// FloatGoal: jump (swim up) while deeper than the jump threshold or in lava.
#[derive(Clone, Debug)]
pub struct Float;
impl Goal for Float {
    goal_clone!();
    fn flags(&self) -> u8 {
        JUMP
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.floats()
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
        if m.random.next_float() < 0.8 {
            m.ai.jump = true;
        }
    }
}
/// `ClimbOnTopOfPowderSnowGoal`: a powder-snow walker standing in powder snow
/// jumps while the block above is powder snow or has no collision.
#[derive(Clone, Debug)]
pub struct ClimbOnTopOfPowderSnow;
impl Goal for ClimbOnTopOfPowderSnow {
    goal_clone!();
    fn flags(&self) -> u8 {
        JUMP
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // wasInPowderSnow || isInPowderSnow: the freeze tick has read the
        // powder snow the mob's box touches before the goals run.
        if !super::ai::in_powder_snow(m, cx.w)
            || !cx
                .w
                .entity_type_is("minecraft:powder_snow_walkable_mobs", &m.kind.id)
        {
            return false;
        }
        // Mob.blockPosition().above()
        let [x, y, z] = block_of(m);
        let above = [x, y + 1, z];
        cx.w.block_name(above[0], above[1], above[2]) == "minecraft:powder_snow"
            || cx.w.collision_bounds(above).is_none()
    }
    fn every_tick(&self) -> bool {
        true
    }
    /// `ClimbOnTopOfPowderSnowGoal.tick`: ask the mob to jump.
    fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
        m.ai.jump = true;
    }
}
/// PanicGoal: flee to a random position after panic-causing damage (towards
/// water while burning).
#[derive(Clone, Debug)]
pub struct Panic {
    pub speed: f64,
    /// Only the damage of `#panic_environmental_causes` (a wolf).
    pub environmental: bool,
    /// `TurtlePanicGoal`: always look for water this far away, not only
    /// when on fire.
    pub water_range: Option<i32>,
    pos: [f64; 3],
}
impl Panic {
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            environmental: false,
            water_range: None,
            pos: [0.0; 3],
        }
    }
    /// `TurtlePanicGoal`.
    pub fn looking_for_water(mut self, range: i32) -> Self {
        self.water_range = Some(range);
        self
    }
}
#[path = "animal_panic.rs"]
mod animal_panic;
pub(crate) use animal_panic::animal_water_pos;
pub use animal_panic::{AnimalPanic, water_pos};

pub fn should_panic(m: &Mob) -> bool {
    m.last_damage
        .is_some_and(|(d, t)| d.causes_panic() && i64::from(m.age) - t <= 40)
}
impl Goal for Panic {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let wanted = if self.environmental {
            m.last_damage.is_some_and(|(d, t)| {
                super::armadillo::environmental(d.kind) && i64::from(m.age) - t <= 40
            })
        } else {
            should_panic(m)
        };
        if !wanted {
            return false;
        }
        if let Some(range) = self.water_range.or((m.fire_ticks > 0).then_some(5))
            && let Some(p) = water_pos(m, cx.w, range)
        {
            self.pos = p.map(f64::from);
            return true;
        }
        match m.default_random_pos(cx.w, 5, 4) {
            Some(p) => {
                self.pos = p;
                true
            }
            None => false,
        }
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.nav_move_to(cx.w, self.pos, self.speed);
        m.ai.panicking = true;
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.ai.panicking = false;
    }
}
#[cfg(test)]
#[path = "melee_timing_tests.rs"]
mod melee_timing_tests;
#[path = "goals/stroll.rs"]
mod stroll;
pub use stroll::Stroll;
/// LookAtPlayerGoal (player targets only).
#[derive(Clone, Debug)]
pub struct LookAtPlayer {
    pub range: f32,
    pub probability: f32,
    pub only_horizontal: bool,
    /// `LookAtPlayerGoal(Mob.class, ...)`: the nearest mob, not the player.
    pub mobs: bool,
    /// `LookAtPlayerGoal(<species class>, ...)`: only these species, subclasses too.
    pub only: &'static [Species],
    /// InteractGoal: LOOK and MOVE.
    pub interact: bool,
    look_at: Option<Who>,
    /// The player `look_at`'s `Who::Player` is, among the level's.
    look_player: Option<super::PlayerKey>,
    look_time: i32,
}
impl LookAtPlayer {
    pub fn new(range: f32) -> Self {
        Self {
            range,
            probability: 0.02,
            only_horizontal: false,
            mobs: false,
            only: &[],
            interact: false,
            look_at: None,
            look_player: None,
            look_time: 0,
        }
    }
    /// `LookAtPlayerGoal(this, Mob.class, range)`.
    pub fn mobs(range: f32) -> Self {
        Self {
            mobs: true,
            ..Self::new(range)
        }
    }
    /// `LookAtPlayerGoal(this, <species class>, range)`.
    pub fn species(list: &'static [Species], range: f32) -> Self {
        Self {
            only: list,
            ..Self::mobs(range)
        }
    }
    /// `InteractGoal(this, Player.class, range, probability)`.
    pub fn interact(range: f32, probability: f32) -> Self {
        Self {
            interact: true,
            ..Self::new(range).probability(probability)
        }
    }
    pub fn probability(mut self, p: f32) -> Self {
        self.probability = p;
        self
    }
    /// The goal's look target, alive, with its position and eye height.
    fn look_target(&self, w: &MobWorld) -> Option<(Vec3, f64)> {
        match self.look_at? {
            Who::Player => self
                .look_player
                .and_then(|key| w.player_view(key))
                .filter(|p| p.alive)
                .map(|p| (p.position, p.eye[1])),
            Who::Mob(id) => w
                .seen(id)
                .filter(|s| s.alive)
                .map(|s| (s.position, s.eye_y)),
        }
    }
}
impl Goal for LookAtPlayer {
    goal_clone!();
    fn flags(&self) -> u8 {
        if self.interact { LOOK | MOVE } else { LOOK }
    }
    fn name(&self) -> &'static str {
        if self.interact {
            "InteractGoal"
        } else {
            "LookAtPlayer"
        }
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.random.next_float() >= self.probability {
            return false;
        }
        self.look_at = None;
        let range = f64::from(self.range);
        if !self.mobs {
            // `getNearestPlayer(lookAtContext, mob, x, eyeY, z)`: of every player
            // of the level, the nearest one it sees (`forNonCombat`, creative
            // players too), never one riding it (`EntitySelector.notRiding`).
            let from = Vec3::new(m.position.x, m.eye_y(), m.position.z);
            self.look_player = cx.w.nearest_player(m, from, |m, w| {
                !super::riders::player_rides(m, w) && m.can_see_player(w, range)
            });
            if self.look_player.is_some() {
                self.look_at = Some(Who::Player);
            }
            return self.look_at.is_some();
        }
        // level.getNearestEntity(mobs in the box inflated by (range, 3, range)).
        let area = m.bounds().inflate(Vec3::new(range, 3.0, range));
        let (id, only) = (m.id, self.only);
        let at = Vec3::new(m.position.x, m.eye_y(), m.position.z);
        // The same walk in the same order, without collecting the candidates
        // first: `sees` only reads the world (and this mob's seen cache), so
        // picking the best as they come meets them exactly as the list did.
        let mut best: Option<(u32, f64)> = None;
        for s in cx.w.others_near(area) {
            if s.id == id
                || !s.alive
                || !s.bounds.intersects(area)
                || (!only.is_empty() && !only.contains(&s.species))
            {
                continue;
            }
            let (cid, pos) = (s.id, s.position);
            let reach = range.max(2.0);
            if m.distance_sqr(pos) > reach * reach || !m.sees(cx.w, Who::Mob(cid)) {
                continue;
            }
            let d = pos.distance_squared(at);
            if best.is_none_or(|(_, b)| d < b) {
                best = Some((cid, d));
            }
        }
        self.look_at = best.map(|(cid, _)| Who::Mob(cid));
        self.look_at.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some((pos, _)) = self.look_target(cx.w) else {
            return false;
        };
        m.distance_sqr(pos) <= f64::from(self.range * self.range) && self.look_time > 0
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        self.look_time = reduced(40 + m.random.next_int_bound(40).unwrap_or(0));
    }
    fn stop(&mut self, _: &mut Mob, _: &mut Cx) {
        self.look_at = None;
        self.look_player = None;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some((pos, eye)) = self.look_target(cx.w) {
            let y = if self.only_horizontal { m.eye_y() } else { eye };
            m.look_at([pos.x, y, pos.z]);
            self.look_time -= 1;
        }
    }
}
/// RandomLookAroundGoal.
#[derive(Clone, Debug, Default)]
pub struct RandomLookAround {
    rel: [f64; 2],
    time: i32,
}
impl Goal for RandomLookAround {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.random.next_float() < 0.02
    }
    fn can_continue(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
        self.time >= 0
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        let r = std::f64::consts::TAU * m.random.next_double();
        self.rel = [jmath::cos(r), jmath::sin(r)];
        self.time = 20 + m.random.next_int_bound(20).unwrap_or(0);
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
        self.time -= 1;
        let at = [
            m.position.x + self.rel[0],
            m.eye_y(),
            m.position.z + self.rel[1],
        ];
        m.look_at(at);
    }
}
/// MeleeAttackGoal (and ZombieAttackGoal's raised arms when `zombie`).
#[derive(Clone, Debug)]
pub struct MeleeAttack {
    pub speed: f64,
    pub follow_unseen: bool,
    pub zombie: bool,
    /// `PolarBear.PolarBearMeleeAttackGoal`: rears up before each strike.
    pub polar_bear: bool,
    path_target: [f64; 3],
    recalc: i32,
    pub until_attack: i32,
    last_check: i64,
    raise_arm: i32,
    /// Ticks between attacks (20 unless set).
    pub interval: i32,
    /// Ticks between attacks for a baby, when they differ.
    pub baby_interval: Option<i32>,
    /// The sound played after each strike (a fox's bite).
    pub bite: Option<&'static str>,
    /// A strike counter with a delay and a hit tick instead of a cooldown
    /// (`AnimationAttackGoal`); see [`MeleeTiming`].
    pub timing: Option<MeleeTiming>,
    /// `AnimationAttackGoal.counter`: 0 idle, else the tick of the swing.
    counter: i32,
    /// `AnimationAttackGoal.timeout`: ticks the target has been out of reach.
    timeout: i32,
}
/// A melee strike that lands at a tick of an attack animation, as a mod's
/// `AnimationAttackGoal(mob, speed, followUnseen, attackDelay, attackTick)`:
/// a target within `reach_sqr` starts a counter at 1, the counter runs
/// until it reaches `delay` and then goes back to 0, and the hit is dealt on
/// the tick the counter equals `hit_tick` (while the target is in reach). A
/// `hit_tick` of `delay` or more never hits, as in the original.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeleeTiming {
    /// `attackDelay`: ticks of one swing.
    pub delay: i32,
    /// `attackTick`: the tick of the swing that deals the hit.
    pub hit_tick: i32,
    /// Squared distance between the two positions that counts as in reach
    /// (`getMeleeAttackRangeSqr`).
    pub reach_sqr: f64,
}
/// The goal stops continuing after this many ticks out of reach.
const TIMED_MELEE_GIVE_UP: i32 = 60;
impl MeleeTiming {
    /// One tick of `AnimationAttackGoal`'s counter. `near` is whether the
    /// target is within reach. Returns whether the hit lands this tick.
    pub fn step(&self, counter: &mut i32, timeout: &mut i32, near: bool) -> bool {
        let mut hit = false;
        if near {
            if *counter == 0 {
                *counter += 1;
            }
            hit = *counter == self.hit_tick && self.hit_tick < self.delay;
            *timeout = 0;
        } else {
            *timeout += 1;
        }
        if *counter != 0 {
            *counter += 1;
        }
        if *counter >= self.delay {
            *counter = 0;
        }
        hit
    }
}
impl MeleeAttack {
    pub fn new(speed: f64, follow_unseen: bool) -> Self {
        Self {
            speed,
            follow_unseen,
            zombie: false,
            polar_bear: false,
            path_target: [0.0; 3],
            recalc: 0,
            until_attack: 0,
            last_check: 0,
            raise_arm: 0,
            interval: 20,
            baby_interval: None,
            bite: None,
            timing: None,
            counter: 0,
            timeout: 0,
        }
    }
    /// `AnimationAttackGoal`: the hit comes at `timing.hit_tick` of a swing
    /// that lasts `timing.delay` ticks, not from a cooldown.
    pub fn timed(mut self, timing: MeleeTiming) -> Self {
        self.timing = Some(timing);
        self
    }
    pub fn zombie(mut self) -> Self {
        self.zombie = true;
        self
    }
    pub fn polar_bear(mut self) -> Self {
        self.polar_bear = true;
        self
    }
    pub fn interval(mut self, ticks: i32) -> Self {
        self.interval = ticks;
        self
    }
    /// `MeleeAttack.create(adult)` for adults, `create(baby)` for babies.
    pub fn intervals(mut self, adult: i32, baby: i32) -> Self {
        self.interval = adult;
        self.baby_interval = Some(baby);
        self
    }
    /// `FoxMeleeAttackGoal.checkAndPerformAttack`: the bite after each strike.
    pub fn bite(mut self, sound: &'static str) -> Self {
        self.bite = Some(sound);
        self
    }
}
impl Goal for MeleeAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn zombie_attack_interval(&self) -> Option<i32> {
        self.zombie.then_some(self.interval)
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if cx.w.game_time - self.last_check < 20 {
            return false;
        }
        self.last_check = cx.w.game_time;
        let Some(t) = m.target_info(cx.w) else {
            return false;
        };
        if !t.alive {
            return false;
        }
        let path = m.create_path_to_entity(cx.w, [t.position.x, t.position.y, t.position.z], 0);
        let ok = path.is_some() || m.within_melee_range(cx.w, &t);
        m.ai.pending_path = path;
        ok
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(t) = m.target_info(cx.w) else {
            return false;
        };
        if !t.alive {
            return false;
        }
        if self.timing.is_some() && self.timeout >= TIMED_MELEE_GIVE_UP {
            return false;
        }
        if !self.follow_unseen {
            return !m.ai.nav.is_done();
        }
        // `MeleeAttackGoal.canContinueToUse`'s follow branch re-checks
        // `isWithinHome(target.blockPosition())` and refuses a spectator or
        // creative player.
        m.within_home_at(t.position)
            && !(t.is_player
                && (t.creative
                    || !t.can_be_seen_as_enemy
                    || cx
                        .w
                        .selected_player()
                        .is_some_and(|p| p.spectator || p.hidden)))
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, self.speed);
        m.ai.aggressive = true;
        self.recalc = 0;
        self.until_attack = 0;
        self.raise_arm = 0;
        self.timeout = 0;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(t) = m.target_info(cx.w)
            && t.is_player
            && (t.creative || !t.can_be_seen_as_enemy)
        {
            m.set_ai_target(cx.w, None);
        }
        m.ai.aggressive = false;
        m.nav_stop();
        if self.polar_bear {
            super::polar_bear::set_standing(m, false);
        }
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else { return };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        m.look_at_speed([t.position.x, t.eye_y, t.position.z], 30.0, 30.0);
        self.recalc = (self.recalc - 1).max(0);
        let moved = (t.position.x - self.path_target[0]).powi(2)
            + (t.position.y - self.path_target[1]).powi(2)
            + (t.position.z - self.path_target[2]).powi(2)
            >= 1.0;
        if (self.follow_unseen || m.sees(cx.w, who))
            && self.recalc <= 0
            && (self.path_target == [0.0; 3] || moved || m.random.next_float() < 0.05)
        {
            self.path_target = [t.position.x, t.position.y, t.position.z];
            self.recalc = 4 + m.random.next_int_bound(7).unwrap_or(0);
            let d = m.distance_sqr(t.position);
            if d > 1024.0 {
                self.recalc += 10;
            } else if d > 256.0 {
                self.recalc += 5;
            }
            if !m.nav_move_to_entity(cx.w, self.path_target, 0, self.speed) {
                self.recalc += 15;
            }
            self.recalc = adjusted(true, self.recalc);
        }
        self.until_attack = (self.until_attack - 1).max(0);
        if let Some(timing) = self.timing {
            let near = m.distance_sqr(t.position) < timing.reach_sqr;
            if timing.step(&mut self.counter, &mut self.timeout, near) {
                super::ai::do_hurt_target(m, who, cx);
            }
        } else if self.polar_bear {
            let cooldown = adjusted(true, self.interval);
            super::polar_bear::check_and_perform_attack(
                &mut self.until_attack,
                cooldown,
                m,
                who,
                &t,
                cx,
            );
        } else if self.until_attack <= 0 && m.within_melee_range(cx.w, &t) && m.sees(cx.w, who) {
            let interval = self.baby_interval.filter(|_| m.is_baby());
            self.until_attack = adjusted(true, interval.unwrap_or(self.interval));
            if let Some(sound) = self.bite {
                // `Fox.FoxMeleeAttackGoal`: hurts and plays `FOX_BITE` without swinging.
                super::ai::do_hurt_target(m, who, cx);
                m.sound(sound, cx.events);
            } else {
                m.swing_for_attack(false);
                super::ai::do_hurt_target(m, who, cx);
            }
        }
        if self.zombie {
            self.raise_arm += 1;
            // `ZombieAttackGoal.tick`: half of the goal's own attack interval,
            // 15 for a frostbite (`RangedZombieMeleeAttackGoal(..., 30, ...)`).
            let interval = self
                .baby_interval
                .filter(|_| m.is_baby())
                .unwrap_or(self.interval);
            m.ai.aggressive =
                self.raise_arm >= 5 && self.until_attack < adjusted(true, interval) / 2;
        }
    }
}
/// LeapAtTargetGoal.
#[derive(Clone, Debug)]
pub struct LeapAtTarget {
    pub yd: f32,
    target: [f64; 3],
}
impl LeapAtTarget {
    pub fn new(yd: f32) -> Self {
        Self {
            yd,
            target: [0.0; 3],
        }
    }
}
impl Goal for LeapAtTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        JUMP | MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(t) = m.target_info(cx.w) else {
            return false;
        };
        let d = m.distance_sqr(t.position);
        if !(4.0..=16.0).contains(&d) || !m.on_ground {
            return false;
        }
        self.target = [t.position.x, t.position.y, t.position.z];
        m.random.next_int_bound(reduced(5)).unwrap_or(1) == 0
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.on_ground
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        let mut d = [
            self.target[0] - m.position.x,
            0.0,
            self.target[2] - m.position.z,
        ];
        let len_sq = d[0] * d[0] + d[2] * d[2];
        if len_sq > 1.0e-7 {
            let l = len_sq.sqrt();
            d = [
                d[0] / l * 0.4 + m.velocity.x * 0.2,
                0.0,
                d[2] / l * 0.4 + m.velocity.z * 0.2,
            ];
        }
        m.velocity = Vec3::new(d[0], f64::from(self.yd), d[2]);
    }
}
/// What a target goal hunts.
#[derive(Clone, Debug)]
pub enum Prey {
    Player,
    Species(Vec<Species>),
    /// Any mob matching a predicate on its snapshot.
    Filter(fn(&Seen) -> bool),
    /// The player and the mobs of these species in one search, the nearest
    /// of them all (`LivingEntity.class` with a selector naming `Player` and
    /// some mob classes, as `GuardianAttackSelector`).
    PlayerOrSpecies(Vec<Species>),
    /// Any mob matching a predicate on its snapshot and the level, for a selector that reads
    /// what the level's packs bind (an entity type tag).
    InLevel(fn(&Seen, &MobWorld) -> bool),
}
/// NearestAttackableTargetGoal (+ TargetGoal's continue rules).
#[derive(Clone, Debug)]
pub struct NearestTarget {
    pub prey: Prey,
    pub must_see: bool,
    pub must_reach: bool,
    pub interval: i32,
    /// Extra condition on the attacker, checked after the random interval.
    pub when: Option<fn(&Mob, &MobWorld) -> bool>,
    /// Mobs closer than this squared distance are not picked
    /// (`GuardianAttackSelector`: `distanceToSqr > 9`).
    pub beyond_sqr: Option<f64>,
    /// A condition checked before anything else, by subclasses overriding
    /// `canUse` (SpiderTargetGoal: only in the dark).
    pub gate: Option<fn(&Mob, &MobWorld) -> bool>,
    /// The vanilla class name of a subclass (`Goal::name`).
    pub label: Option<&'static str>,
    /// `NearestAttackableTargetGoal.getTargetSearchArea` overridden: the box,
    /// from the attacker and its follow distance, that a mob's bounding box
    /// must touch to be a candidate (`ShulkerDefenseAttackGoal`). Players are
    /// found without it, as `findTarget` asks `getNearestPlayer`.
    pub area: Option<fn(&Mob, f64) -> Aabb>,
    found: Option<Who>,
    target_goal: TargetState,
}
#[derive(Clone, Debug)]
pub struct TargetState {
    unseen: i32,
    pub unseen_memory: i32,
    /// `TargetGoal.getFollowDistance` as a fraction of the follow range.
    pub follow_scale: f64,
}
impl Default for TargetState {
    fn default() -> Self {
        Self {
            unseen: 0,
            unseen_memory: 0,
            follow_scale: 1.0,
        }
    }
}
impl NearestTarget {
    pub fn new(prey: Prey, must_see: bool) -> Self {
        Self {
            prey,
            must_see,
            must_reach: false,
            interval: reduced(10),
            when: None,
            beyond_sqr: None,
            gate: None,
            label: None,
            area: None,
            found: None,
            target_goal: TargetState {
                unseen_memory: 60,
                ..Default::default()
            },
        }
    }
    pub fn player(must_see: bool) -> Self {
        Self::new(Prey::Player, must_see)
    }
    pub fn species(list: &[Species], must_see: bool) -> Self {
        Self::new(Prey::Species(list.to_vec()), must_see)
    }
    pub fn interval(mut self, i: i32) -> Self {
        self.interval = reduced(i);
        self
    }
    /// `TargetGoal.setUnseenMemoryTicks`.
    pub fn unseen_memory(mut self, ticks: i32) -> Self {
        self.target_goal.unseen_memory = ticks;
        self
    }
    /// Scale the follow distance (llamas hunt wolves within a quarter of it).
    pub fn follow_scale(mut self, scale: f64) -> Self {
        self.target_goal.follow_scale = scale;
        self
    }
    pub fn reach(mut self) -> Self {
        self.must_reach = true;
        self
    }
    pub fn when(mut self, f: fn(&Mob, &MobWorld) -> bool) -> Self {
        self.when = Some(f);
        self
    }
    pub fn beyond(mut self, distance_sqr: f64) -> Self {
        self.beyond_sqr = Some(distance_sqr);
        self
    }
    pub fn gate(mut self, f: fn(&Mob, &MobWorld) -> bool) -> Self {
        self.gate = Some(f);
        self
    }
    /// A subclass's `getTargetSearchArea`, for mob prey.
    pub fn search_area(mut self, f: fn(&Mob, f64) -> Aabb) -> Self {
        self.area = Some(f);
        self
    }
    /// A subclass's name, e.g. `NearestAttackableWitchTargetGoal`.
    pub fn named(mut self, label: &'static str) -> Self {
        self.label = Some(label);
        self
    }
}
/// `AbstractIllager.canAttack`: a baby `AbstractVillager` is never attacked.
fn illager_spares(attacker: Species, target: &Seen) -> bool {
    matches!(
        attacker,
        Species::Pillager | Species::Vindicator | Species::Evoker | Species::Illusioner
    ) && target.baby
        && matches!(target.species, Species::Villager | Species::WanderingTrader)
}
/// `Entity.isAlliedTo`: scoreboard teams and the two-way ally hooks used by illagers.
fn target_is_ally(
    w: &MobWorld,
    attacker_team: Option<&crate::scoreboard::Team>,
    attacker_is_illager: bool,
    attacker_is_illager_friend: bool,
    target_team: Option<&crate::scoreboard::Team>,
    target_seen: Option<&Seen>,
) -> bool {
    let scoreboard_ally =
        attacker_team.is_some_and(|own| crate::scoreboard::teams_allied(Some(own), target_team));
    let illager_ally = attacker_team.is_none()
        && target_team.is_none()
        && ((attacker_is_illager
            && target_seen
                .is_some_and(|s| w.entity_type_is("minecraft:illager_friends", &s.kind.id)))
            // `Entity.isAlliedTo` asks both entities, so a data-pack illager in the
            // friends tag is allied to a target that is itself an illager.
            || (attacker_is_illager_friend
                && target_seen.is_some_and(crate::mobs::llama::is_illager)));
    scoreboard_ally || illager_ally
}
/// `Mob.canAttackType` (`IronGolem.canAttackType`): a Ghast is never a mob's target, and a
/// Creeper never an iron golem's. `TargetingConditions.test` asks it when a target is found
/// and when it is kept.
pub fn refuses_attack_type(attacker: Species, target: Species) -> bool {
    target == Species::Ghast || (attacker == Species::IronGolem && target == Species::Creeper)
}

/// TargetGoal.canContinueToUse
pub fn target_continue(st: &mut TargetState, must_see: bool, m: &mut Mob, cx: &mut Cx) -> bool {
    let Some(who) = m.ai.target else { return false };
    let target_seen = match who {
        Who::Mob(id) => cx.w.seen(id),
        Who::Player => None,
    };
    if target_seen.is_some_and(|s| illager_spares(m.species(), s)) {
        return false;
    }
    // `TargetGoal.canContinueToUse` drops targets on the mob's own team.
    let own = cx.w.teams.of(Who::Mob(m.id));
    if own.is_some() && crate::scoreboard::teams_allied(own, cx.w.team_of(who)) {
        return false;
    }
    let Some(t) = cx.w.target_info(who) else {
        return false;
    };
    if !t.alive
        || !t.can_be_seen_as_enemy
        || (t.is_player && t.creative)
        || m.spares_target(cx.w, who)
    {
        return false;
    }
    let follow = m.attrs.follow_range * st.follow_scale;
    if m.distance_sqr(t.position) > follow * follow {
        return false;
    }
    if must_see {
        if m.sees(cx.w, who) {
            st.unseen = 0;
        } else {
            st.unseen += 1;
            if st.unseen > reduced(st.unseen_memory) {
                return false;
            }
        }
    }
    m.set_ai_target(cx.w, Some(who));
    true
}
impl Goal for NearestTarget {
    goal_clone!();
    fn name(&self) -> &'static str {
        self.label.unwrap_or("NearestTarget")
    }
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if let Some(f) = self.gate
            && !f(m, cx.w)
        {
            return false;
        }
        if self.interval > 0 && m.random.next_int_bound(self.interval).unwrap_or(1) != 0 {
            return false;
        }
        // A player's selector is part of the targeting conditions, tested on
        // each player below.
        if let Some(f) = self.when
            && !matches!(self.prey, Prey::Player)
            && !f(m, cx.w)
        {
            return false;
        }
        let range = m.attrs.follow_range * self.target_goal.follow_scale;
        self.found = None;
        // NearestAttackableTargetGoal.findTarget: TargetingConditions.forCombat()
        // always checks the line of sight; mustSee and mustReach only matter
        // to TargetGoal.canContinueToUse and canAttack.
        match &self.prey {
            Prey::Player => {
                // `getNearestPlayer(targetConditions, mob, x, eyeY, z)`: every
                // player of the level, each tested with the goal's selector.
                let from = Vec3::new(m.position.x, m.eye_y(), m.position.z);
                let when = self.when;
                if let Some(key) = cx.w.nearest_player_to_select(m, from, |m, w| {
                    m.can_target_player(w, range, true) && when.is_none_or(|f| f(m, w))
                }) {
                    cx.w.see_player(m, key, 0, cx.events);
                    self.found = Some(Who::Player);
                }
            }
            prey => {
                let pos = Vec3::new(m.position.x, m.eye_y(), m.position.z);
                let id = m.id;
                let attacker = m.species();
                let attacker_is_illager = matches!(
                    attacker,
                    Species::Pillager | Species::Vindicator | Species::Evoker | Species::Illusioner
                );
                let area = self.area.map(|f| f(m, range));
                let w = cx.w;
                let own = w.teams.of(Who::Mob(id));
                let attacker_is_illager_friend =
                    w.entity_type_is("minecraft:illager_friends", &m.kind.id);
                let accepts = move |s: &Seen| {
                    s.id != id
                        && s.targetable
                        // `LivingEntity.canBeSeenAsEnemy`.
                        && !s.invulnerable
                        && !s.playing_dead
                        && !illager_spares(attacker, s)
                        && !refuses_attack_type(attacker, s.species)
                        && area.is_none_or(|a| s.bounds.intersects(a))
                        && match prey {
                            Prey::Species(list) | Prey::PlayerOrSpecies(list) => {
                                list.contains(&s.species)
                            }
                            Prey::Filter(f) => f(s),
                            Prey::InLevel(f) => f(s, w),
                            Prey::Player => false,
                        }
                };
                let found = match prey {
                    Prey::Species(list) | Prey::PlayerOrSpecies(list) => {
                        w.nearest_species(pos, range, list, |s| {
                            let cpos = s.position;
                            accepts(s)
                                && m.distance_sqr(cpos) <= w.reach_sqr(s.id, m, range)
                                && !self.beyond_sqr.is_some_and(|d| m.distance_sqr(cpos) <= d)
                                && !target_is_ally(
                                    w,
                                    own,
                                    attacker_is_illager,
                                    attacker_is_illager_friend,
                                    w.teams.of(Who::Mob(s.id)),
                                    Some(s),
                                )
                                && m.sees(w, Who::Mob(s.id))
                        })
                    }
                    _ => w.nearest(pos, range, |s| {
                        let cpos = s.position;
                        accepts(s)
                            && m.distance_sqr(cpos) <= w.reach_sqr(s.id, m, range)
                            && !self.beyond_sqr.is_some_and(|d| m.distance_sqr(cpos) <= d)
                            && !target_is_ally(
                                w,
                                own,
                                attacker_is_illager,
                                attacker_is_illager_friend,
                                w.teams.of(Who::Mob(s.id)),
                                Some(s),
                            )
                            && m.sees(w, Who::Mob(s.id))
                    }),
                };
                let nearest = found.map(|s| {
                    self.found = Some(Who::Mob(s.id));
                    s.position.distance_squared(pos)
                });
                // `getNearestEntity` over one list of players and mobs: the
                // player wins only when it is nearer to the eyes than the
                // nearest mob that passed.
                if matches!(prey, Prey::PlayerOrSpecies(_))
                    && let Some(p) = cx.w.selected_player().map(|p| p.position)
                    && nearest.is_none_or(|d| p.distance_squared(pos) < d)
                    && !self.beyond_sqr.is_some_and(|d| m.distance_sqr(p) <= d)
                    && m.can_target_player(cx.w, range, true)
                {
                    self.found = Some(Who::Player);
                }
            }
        }
        self.found.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        target_continue(&mut self.target_goal, self.must_see, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, self.found);
        self.target_goal.unseen = 0;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
    }
}
/// HurtByTargetGoal (optionally alerting others of the same species).
#[derive(Clone, Debug)]
pub struct HurtByTarget {
    pub alert: bool,
    /// Species that should not be alerted.
    pub alert_except: Vec<Species>,
    /// Attackers ignored (e.g. zombified piglins ignore other zombified piglins).
    pub ignore: Vec<Species>,
    /// `Bee.BeeHurtByOtherGoal`: kept only while angry, and alerting others
    /// only when the attacker is in sight.
    pub bee: bool,
    /// Whom `alertOther` calls: a filter on the mob (`PandaHurtByTargetGoal`
    /// calls aggressive pandas only).
    pub alert_if: Option<fn(&Seen) -> bool>,
    /// `PolarBear.PolarBearHurtByTargetGoal`: a hurt cub only calls the
    /// adult bears and drops the target itself.
    pub polar_bear: bool,
    timestamp: i32,
    st: TargetState,
}
impl HurtByTarget {
    pub fn new() -> Self {
        Self {
            alert: false,
            alert_except: vec![],
            ignore: vec![],
            bee: false,
            alert_if: None,
            polar_bear: false,
            timestamp: 0,
            st: TargetState {
                unseen_memory: 300,
                ..Default::default()
            },
        }
    }
    pub fn alert(mut self) -> Self {
        self.alert = true;
        self
    }
    pub fn ignoring(mut self, s: &[Species]) -> Self {
        self.ignore = s.to_vec();
        self
    }
    pub fn bee(mut self) -> Self {
        self.bee = true;
        self
    }
    pub fn alert_if(mut self, f: fn(&Seen) -> bool) -> Self {
        self.alert_if = Some(f);
        self
    }
    pub fn polar_bear(mut self) -> Self {
        self.polar_bear = true;
        self
    }
}
impl Default for HurtByTarget {
    fn default() -> Self {
        Self::new()
    }
}
impl HurtByTarget {
    /// The rest of `HurtByTargetGoal.canUse` for the attacker `by`.
    fn answers(&self, m: &mut Mob, w: &MobWorld, by: Who) -> bool {
        if let Who::Mob(id) = by
            && w.seen(id).is_some_and(|s| self.ignore.contains(&s.species))
        {
            return false;
        }
        let target_seen = match by {
            Who::Mob(id) => w.seen(id),
            Who::Player => None,
        };
        let attacker_is_illager = matches!(
            m.species(),
            Species::Pillager | Species::Vindicator | Species::Evoker | Species::Illusioner
        );
        let attacker_is_illager_friend = w.entity_type_is("minecraft:illager_friends", &m.kind.id);
        if target_is_ally(
            w,
            w.teams.of(Who::Mob(m.id)),
            attacker_is_illager,
            attacker_is_illager_friend,
            w.team_of(by),
            target_seen,
        ) {
            return false;
        }
        let Some(t) = w.target_info(by) else {
            return false;
        };
        t.alive
            && t.can_be_seen_as_enemy
            && !(t.is_player && t.creative)
            // HurtByTargetGoal.canUse ends with canAttack(lastHurtByMob).
            && !m.spares_target(w, by)
            // TargetGoal.canAttack: Mob.isWithinHome(target.blockPosition()).
            && m.within_home_at(t.position)
    }
}
impl Goal for HurtByTarget {
    goal_clone!();
    fn name(&self) -> &'static str {
        if self.bee {
            "BeeHurtByOtherGoal"
        } else if self.polar_bear {
            "PolarBearHurtByTargetGoal"
        } else {
            "HurtByTarget"
        }
    }
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(by) = m.ai.last_hurt_by else {
            return false;
        };
        if m.ai.last_hurt_by_time == self.timestamp {
            return false;
        }
        // `HurtByTargetGoal.canUse`: with universal anger on, a player's hit
        // is left to the anger goals, never a direct retaliation.
        if by == Who::Player && cx.w.universal_anger {
            return false;
        }
        match by {
            Who::Mob(_) => self.answers(m, cx.w, by),
            Who::Player => {
                cx.w.attacking_player(m)
                    .is_some_and(|key| cx.w.as_player(m, key, |m, w| self.answers(m, w, by)))
            }
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if self.bee && !super::bee::angry(m, cx.w) {
            return false;
        }
        target_continue(&mut self.st, true, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.ai.last_hurt_by == Some(Who::Player)
            && let Some(key) = cx.w.attacking_player(m)
        {
            cx.w.turn_on_player(m, key, cx.events);
        }
        m.set_ai_target(cx.w, m.ai.last_hurt_by);
        self.timestamp = m.ai.last_hurt_by_time;
        self.st.unseen_memory = 300;
        self.st.unseen = 0;
        // PolarBearHurtByTargetGoal.start: a cub alerts the adults itself.
        let cub = self.polar_bear && m.is_baby();
        if (self.alert || cub)
            && let Some(by) = m.ai.target
        {
            let range = m.attrs.follow_range;
            let species = m.species();
            let id = m.id;
            let pos = m.position;
            // TamableAnimal: its owner (`getOwner`, none for a wild one) and
            // whether it is a pet at all.
            let tamable = m.is_tamable_animal();
            let owner = m.extra.tame.then_some(m.extra.owner).flatten();
            let player = cx.w.selected_player().map(|p| p.uuid);
            // `HurtByTargetGoal.alertOthers` treats each recipient as the
            // attacker and the original attacker as its target. Resolve the
            // target snapshot once before filtering recipients.
            let attacker_team = cx.w.team_of(by);
            let attacker_seen = match by {
                Who::Mob(id) => cx.w.seen(id),
                Who::Player => None,
            };
            let ids: Vec<u32> =
                cx.w.others
                    .iter()
                    .filter(|s| {
                        s.id != id
                            && s.alive
                            && s.species == species
                            && s.target.is_none()
                            && (s.position.x - pos.x).abs() <= range + 1.0
                            && (s.position.y - pos.y).abs() <= 11.0
                            && (s.position.z - pos.z).abs() <= range + 1.0
                    })
                    .filter(|s| !self.alert_except.contains(&s.species))
                    .filter(|s| self.alert_if.is_none_or(|f| f(s)))
                    // PolarBearHurtByTargetGoal.alertOther: adults only.
                    .filter(|s| !(self.polar_bear && s.baby))
                    .filter(|s| Who::Mob(s.id) != by)
                    // HurtByTargetGoal.alertOthers: a pet is only called by a
                    // pet with the same owner.
                    .filter(|s| !tamable || s.tame.then_some(s.owner).flatten() == owner)
                    // TamableAnimal.considersEntityAsAlly: a pet tamed by the
                    // player who hurt it is allied with them, so it is not called.
                    .filter(|s| {
                        !(tamable
                            && by == Who::Player
                            && s.tame
                            && s.owner.is_some()
                            && s.owner == player)
                    })
                    // `HurtByTargetGoal.alertOthers` skips recipients allied
                    // with the attacker, including scoreboard-team allies.
                    .filter(|s| {
                        !target_is_ally(
                            cx.w,
                            cx.w.teams.of(Who::Mob(s.id)),
                            matches!(
                                s.species,
                                Species::Pillager
                                    | Species::Vindicator
                                    | Species::Evoker
                                    | Species::Illusioner
                            ),
                            cx.w.entity_type_is("minecraft:illager_friends", &s.kind.id),
                            attacker_team,
                            attacker_seen,
                        )
                    })
                    .map(|s| s.id)
                    .collect();
            // Bee.BeeHurtByOtherGoal.alertOther: only with the attacker in sight.
            if self.bee && !ids.is_empty() && !m.sees(cx.w, by) {
                return;
            }
            for other in ids {
                // A target-change hook may have switched the selected player:
                // the alert carries the one this mob now targets.
                cx.events.push(cx.w.route_player_event(MobEvent::SetTarget {
                    mob: other,
                    target: by,
                    player: None,
                }));
            }
        }
        if cub {
            m.set_ai_target(cx.w, None);
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
    }
}
/// What an AvoidEntityGoal flees from.
#[derive(Clone, Debug)]
pub enum Avoid {
    Player,
    Species(Vec<Species>),
}
/// AvoidEntityGoal.
#[derive(Clone, Debug)]
pub struct AvoidEntity {
    pub what: Avoid,
    pub max_dist: f32,
    pub walk: f64,
    pub sprint: f64,
    /// Extra condition on the avoider (e.g. untamed cats only).
    pub when: Option<fn(&Mob) -> bool>,
    /// Extra condition on the player or mob avoided (`AvoidEntityGoal`'s
    /// predicate: a sneaking player, a tame wolf).
    pub player_when: Option<fn(&Mob, &super::PlayerView) -> bool>,
    pub seen_when: Option<fn(&Seen) -> bool>,
    from: Vec3,
    /// The mob being avoided (`toAvoid`), when it is one.
    pub found: Option<u32>,
}
impl AvoidEntity {
    pub fn new(what: Avoid, max_dist: f32, walk: f64, sprint: f64) -> Self {
        Self {
            what,
            max_dist,
            walk,
            sprint,
            when: None,
            player_when: None,
            seen_when: None,
            from: Vec3::ZERO,
            found: None,
        }
    }
    pub fn when(mut self, f: fn(&Mob) -> bool) -> Self {
        self.when = Some(f);
        self
    }
    pub fn player_when(mut self, f: fn(&Mob, &super::PlayerView) -> bool) -> Self {
        self.player_when = Some(f);
        self
    }
    pub fn seen_when(mut self, f: fn(&Seen) -> bool) -> Self {
        self.seen_when = Some(f);
        self
    }
    /// The target the goal flees from, before the random retreat position and
    /// the path. `AvoidEntityGoal` finds it with `TargetingConditions.forCombat()`:
    /// for the player that is `canAttack` (`LivingEntity.canAttack` refuses a
    /// player in Peaceful), the range scaled by `getVisibilityPercent` with a
    /// floor of 2 and line of sight required; the species arm needs the line of
    /// sight too, because `checkLineOfSight` defaults to true. Without them an
    /// animal fled a player behind a wall, a sneaking or invisible one from the
    /// full range, and in Peaceful where vanilla animals ignore the player.
    fn avoid_target(&mut self, m: &mut Mob, cx: &mut Cx) -> Option<Vec3> {
        let max = f64::from(self.max_dist);
        if matches!(self.what, Avoid::Player) {
            let wanted = cx.w.selected_player().is_none_or(|p| {
                self.player_when.is_none_or(|f| f(m, p))
                    && (p.position.y - m.position.y).abs() <= max + 3.0
            });
            // `can_target_player` refuses a player in Peaceful (`spares_players`).
            if !wanted || !m.can_target_player(cx.w, max, true) {
                return None;
            }
            return cx.w.selected_player().map(|p| p.position);
        }
        let Avoid::Species(list) = &self.what else {
            return None;
        };
        let id = m.id;
        let y = m.position.y;
        let seen_when = self.seen_when;
        let hit = cx.w.nearest_species(m.position, max, list, move |s| {
            s.id != id
                && !s.invulnerable
                && list.contains(&s.species)
                && seen_when.is_none_or(|f| f(s))
                && (s.position.y - y).abs() <= 3.0 + max
                && m.distance_sqr(s.position) <= max * max
                && m.sees(cx.w, Who::Mob(s.id))
        });
        self.found = hit.map(|s| s.id);
        hit.map(|s| s.position)
    }
}
impl Goal for AvoidEntity {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if let Some(f) = self.when
            && !f(m)
        {
            return false;
        }
        let max = f64::from(self.max_dist);
        let Some(from) = self.avoid_target(m, cx) else {
            return false;
        };
        // The player arm already applied the visibility-scaled range (floor 2);
        // the species arm only got a box test from `nearby`.
        if !matches!(self.what, Avoid::Player) && m.distance_sqr(from) > max * max {
            return false;
        }
        let Some(pos) = m.default_random_pos_away(cx.w, 16, 7, [from.x, from.y, from.z]) else {
            return false;
        };
        let to_pos =
            (from.x - pos[0]).powi(2) + (from.y - pos[1]).powi(2) + (from.z - pos[2]).powi(2);
        if to_pos < m.distance_sqr(from) {
            return false;
        }
        self.from = from;
        let path = m.create_path_to(cx.w, pos.map(jmath::floor_i32), 0);
        m.ai.pending_path = path;
        m.ai.pending_path.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, self.walk);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let from = match &self.what {
            Avoid::Player => {
                cx.w.selected_player()
                    .map(|p| p.position)
                    .unwrap_or(self.from)
            }
            Avoid::Species(_) => self.from,
        };
        m.ai.nav.speed_modifier = if m.distance_sqr(from) < 49.0 {
            self.sprint
        } else {
            self.walk
        };
    }
}
/// TemptGoal: follow a player holding one of the items.
#[derive(Clone, Debug)]
pub struct Tempt {
    pub speed: f64,
    pub items: Arc<[String]>,
    pub can_scare: bool,
    pub stop_distance: f64,
    /// `TemptGoal.player`: the player it follows.
    player: Option<super::PlayerKey>,
    p: [f64; 3],
    rot: [f64; 2],
    calm_down: i32,
}
impl Tempt {
    pub fn new(speed: f64, items: Arc<[String]>, can_scare: bool) -> Self {
        Self {
            speed,
            items,
            can_scare,
            stop_distance: 2.5,
            player: None,
            p: [0.0; 3],
            rot: [0.0; 2],
            calm_down: 0,
        }
    }
    /// `TemptGoal.player`: the player it follows, for a wrapper goal that
    /// tracks them by identity (`CatTemptGoal.selectedPlayer`).
    pub fn tempting_player(&self) -> Option<super::PlayerKey> {
        self.player
    }
    fn wants(&self, item: &Option<Arc<str>>) -> bool {
        item.as_ref()
            .is_some_and(|i| self.items.iter().any(|t| t.as_str() == &**i))
    }
    /// `TEMPT_TARGETING.range(TEMPT_RANGE).selector(shouldFollow)` for the
    /// tick's player: in play, holding the item, within the range scaled by
    /// their visibility.
    fn tempted_by(&self, m: &Mob, w: &MobWorld) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        let wants =
            p.alive && !p.spectator && (self.wants(&p.main_hand) || self.wants(&p.off_hand));
        // With no visibility hook to answer, a player who is not tempting or
        // past the widest possible range (visibility clamps to 10, so the
        // reach is at most 100 blocks) cannot start the goal whatever the
        // visibility would be: skip computing it. A hook is still asked every
        // call, exactly as before.
        if w.mob_hooks.is_none() && !wants {
            return false;
        }
        let dist = m.distance_sqr(p.position);
        if w.mob_hooks.is_none() && dist > 10_000.0 {
            return false;
        }
        let range = w.player_visibility(p, m.id, p.visibility_percent(&m.kind.id));
        wants && dist <= (10.0 * range).max(2.0).powi(2)
    }
}
impl Goal for Tempt {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if self.calm_down > 0 {
            self.calm_down -= 1;
            return false;
        }
        // `getNearestPlayer(targetingConditions, mob)`: of every player of the
        // level, the nearest one holding the item.
        let at = m.position;
        self.player = cx.w.nearest_player(m, at, |m, w| self.tempted_by(m, w));
        self.player.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if self.can_scare
            && let Some(p) = self.player.and_then(|key| cx.w.player_view(key))
        {
            if m.distance_sqr(p.position) < 36.0 {
                let moved = (p.position.x - self.p[0]).powi(2)
                    + (p.position.y - self.p[1]).powi(2)
                    + (p.position.z - self.p[2]).powi(2);
                if moved > 0.010_000_000_000_000_002 {
                    return false;
                }
                let (yaw, pitch) = look_angles(p.look);
                if (pitch - self.rot[0]).abs() > 5.0 || (yaw - self.rot[1]).abs() > 5.0 {
                    return false;
                }
            } else {
                self.p = [p.position.x, p.position.y, p.position.z];
            }
            let (yaw, pitch) = look_angles(p.look);
            self.rot = [pitch, yaw];
        }
        self.can_use(m, cx)
    }
    fn start(&mut self, _: &mut Mob, cx: &mut Cx) {
        if let Some(p) = self.player.and_then(|key| cx.w.player_view(key)) {
            self.p = [p.position.x, p.position.y, p.position.z];
        }
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.player = None;
        m.nav_stop();
        self.calm_down = reduced(100);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(p) = self.player.and_then(|key| cx.w.player_view(key)).cloned() else {
            return;
        };
        let (y, x) = (m.kind.max_head_y_rot + 20.0, m.max_head_x_rot());
        m.look_at_speed(p.eye, y, x);
        if m.distance_sqr(p.position) < self.stop_distance * self.stop_distance {
            m.nav_stop();
        } else {
            m.nav_move_to_entity(
                cx.w,
                [p.position.x, p.position.y, p.position.z],
                1,
                self.speed,
            );
        }
    }
}

mod brain_look;

pub use brain_look::BrainLookAround;

fn look_angles(look: [f64; 3]) -> (f64, f64) {
    let yaw = (-look[0]).atan2(look[2]).to_degrees();
    let pitch = (-look[1]).asin().to_degrees();
    (yaw, pitch)
}
/// BreedGoal: walk to a partner in love and breed after 60 ticks.
#[derive(Clone, Debug)]
pub struct Breed {
    pub speed: f64,
    partner: Option<u32>,
    love_time: i32,
}
impl Breed {
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            partner: None,
            love_time: 0,
        }
    }
}
impl Goal for Breed {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.extra.in_love <= 0 {
            return false;
        }
        let species = m.species();
        // `AnimalMakeLove` only starts while `BREED_TARGET` is absent (a
        // hoglin already walking to a remembered partner does not restart
        // for another, and a hit erasing the memory is what lets it start
        // again).
        if species == Species::Hoglin && m.extra.piglin.breed_target.is_some() {
            return false;
        }
        // Wolf.canMate and Cat.canMate: both tame. The sitting pose sits on the
        // partner side only, and only for a wolf (`wolf.isInSittingPose()`), so
        // a tamed mob ordered to sit still walks off to breed.
        let tamable = matches!(species, Species::Wolf | Species::Cat);
        if tamable && !m.extra.tame {
            return false;
        }
        // Mule keeps AbstractHorse.canMate; CamelHusk.canMate and canFallInLove are false.
        if matches!(species, Species::Mule | Species::CamelHusk) {
            return false;
        }
        // TurtleBreedGoal.canUse: not while carrying an egg.
        if species == Species::Turtle && super::turtle::has_egg(m) {
            return false;
        }
        let id = m.id;
        // Horses and donkeys breed together (AbstractHorse.canParent: tame).
        // Sniffer.canMate: calm states only.
        let sniffer = species == Species::Sniffer;
        if sniffer && !super::sniffer::can_mate_state(m.extra.variant) {
            return false;
        }
        let llama = super::llama::is_llama(species);
        let equine = matches!(species, Species::Horse | Species::Donkey) || llama;
        // Camel.canMate asks AbstractHorse.canParent of both sides: not a
        // vehicle or a passenger and at full health (a camel is always tame).
        let camel = species == Species::Camel;
        // AbstractHorse.canParent: tame, an adult, not a vehicle or passenger
        // and at full health.
        if (equine || camel)
            && (!m.extra.tame
                || m.is_baby()
                || m.rider.is_some()
                || m.extra.rider.is_some()
                || m.extra.mount.is_some()
                || m.health < m.attrs.max_health)
        {
            return false;
        }
        self.partner =
            cx.w.nearest(m.position, 8.0, move |s| {
                let same = s.species == species
                    || llama && super::llama::is_llama(s.species)
                    || !llama && equine && matches!(s.species, Species::Horse | Species::Donkey);
                s.id != id
                    && same
                    && s.in_love
                    && !s.baby
                    && (!tamable || s.tame)
                    // Wolf.canMate: a sitting wolf is no partner.
                    && !(species == Species::Wolf && s.sitting)
                    // AbstractHorse.canParent of the partner.
                    && (!(equine || camel) || s.tame && !s.ridden && s.health >= s.stats[0] as f32)
                    && (!sniffer || super::sniffer::can_mate_state(s.variant))
                    // BreedGoal.getFreePartner: `!potentialPartner.isPanicking()`.
                    && !s.panicking
                    && m.distance_sqr(s.position) <= 64.0
            })
            .map(|s| s.id);
        self.partner.is_some()
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        // `AnimalMakeLove.start`: the partner becomes the hoglin's
        // `BREED_TARGET`, the memory its walk then keys on.
        if m.species() == Species::Hoglin {
            m.extra.piglin.breed_target = self.partner;
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.partner
            .and_then(|p| cx.w.seen(p))
            // BreedGoal.canContinueToUse: `!this.partner.isPanicking()`.
            .is_some_and(|s| s.alive && s.in_love && !s.panicking)
            && self.love_time < 60
            // `AnimalMakeLove.canStillUse`: a hoglin's `BREED_TARGET` must
            // still name this partner, so a hit erasing it stops the walk
            // here even though the love timer runs on.
            && (m.species() != Species::Hoglin
                || m.extra.piglin.breed_target == self.partner)
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        // `AnimalMakeLove.stop` erases its own `BREED_TARGET` and its walk.
        if m.species() == Species::Hoglin {
            m.extra.piglin.breed_target = None;
            m.nav_stop();
        }
        self.partner = None;
        self.love_time = 0;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(p) = self.partner.and_then(|p| cx.w.seen(p)).cloned() else {
            return;
        };
        let x = m.max_head_x_rot();
        m.look_at_speed([p.position.x, p.eye_y, p.position.z], 10.0, x);
        m.nav_move_to_entity(
            cx.w,
            [p.position.x, p.position.y, p.position.z],
            1,
            self.speed,
        );
        self.love_time += 1;
        if self.love_time >= reduced(60) && m.distance_sqr(p.position) < 9.0 {
            let equine = super::equine::breed_offspring(m, &p).map(Box::new);
            let parent_variant =
                super::draws_parent_variant(m.species()).then(|| m.random.next_boolean());
            let (wolf_voice, experience) = super::breeding::voice_and_experience(
                m,
                cx.w,
                equine.is_some() || parent_variant.is_some(),
            );
            m.extra.in_love = 0;
            m.extra.age = 6000;
            // TurtleBreedGoal.breed: the mother carries an egg, not a baby.
            if m.species() == Species::Turtle {
                m.extra.flag = true;
            }
            // Frog.spawnChildFromBreeding: IS_PREGNANT instead of a baby.
            if m.species() == Species::Frog {
                super::frog::set_pregnant(m, true);
            }
            cx.events.push(MobEvent::Breed {
                parent: m.id,
                partner: p.id,
                equine,
                parent_variant,
                wolf_voice,
                experience,
            });
        }
    }
}
/// FollowParentGoal.
#[derive(Clone, Debug)]
pub struct FollowParent {
    pub speed: f64,
    parent: Option<u32>,
    recalc: i32,
}
impl FollowParent {
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            parent: None,
            recalc: 0,
        }
    }
}
impl Goal for FollowParent {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.extra.age >= 0 {
            return false;
        }
        let species = m.species();
        let pos = m.position;
        let mut best: Option<(u32, f64)> = None;
        // Every position in range puts the box's bottom face in this area.
        let area = Aabb::new(
            Vec3::new(pos.x - 9.0, pos.y - 5.0, pos.z - 9.0),
            Vec3::new(pos.x + 9.0, pos.y + 5.0, pos.z + 9.0),
        );
        for s in cx.w.others_near(area).filter(|s| {
            s.alive
                && s.species == species
                && !s.baby
                && (s.position.x - pos.x).abs() <= 8.0
                && (s.position.y - pos.y).abs() <= 4.0
                && (s.position.z - pos.z).abs() <= 8.0
        }) {
            let d = m.distance_sqr(s.position);
            if best.is_none_or(|b| d <= b.1) {
                best = Some((s.id, d));
            }
        }
        match best {
            Some((id, d)) if d >= 9.0 => {
                self.parent = Some(id);
                true
            }
            _ => false,
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.extra.age >= 0 {
            return false;
        }
        let Some(p) = self.parent.and_then(|p| cx.w.seen(p)) else {
            return false;
        };
        let d = m.distance_sqr(p.position);
        p.alive && (9.0..=256.0).contains(&d)
    }
    fn start(&mut self, _: &mut Mob, _: &mut Cx) {
        self.recalc = 0;
    }
    fn stop(&mut self, _: &mut Mob, _: &mut Cx) {
        self.parent = None;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.recalc -= 1;
        if self.recalc <= 0 {
            self.recalc = reduced(10);
            if let Some(p) = self.parent.and_then(|p| cx.w.seen(p)) {
                let at = [p.position.x, p.position.y, p.position.z];
                m.nav_move_to_entity(cx.w, at, 1, self.speed);
            }
        }
    }
}
/// `FollowMobGoal` `(mob, speed, stopDistance, areaSize)`: follows the first
/// visible mob of another class within `area` blocks and keeps `stop` away
/// from it (a parrot hovers by the other animals).
///
/// Left out: vanilla also backs away when the followed mob's look control
/// wants this mob's position; only another `FollowMobGoal` mob of a different
/// class would look at it, and parrots are the only ones that have the goal.
#[derive(Clone, Debug)]
pub struct FollowMob {
    speed: f64,
    stop: f64,
    area: f64,
    following: Option<u32>,
    recalc: i32,
    old_water: f32,
}
impl FollowMob {
    pub fn new(speed: f64, stop: f32, area: f32) -> Self {
        Self {
            speed,
            stop: f64::from(stop),
            area: f64::from(area),
            following: None,
            recalc: 0,
            old_water: 0.0,
        }
    }
}
impl Goal for FollowMob {
    fn name(&self) -> &'static str {
        "FollowMobGoal"
    }
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    /// `FollowMobGoal.canUse`.
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let species = m.species();
        // `getEntitiesOfClass(Mob, getBoundingBox().inflate(areaSize))`.
        let area = m
            .bounds()
            .inflate(Vec3::new(self.area, self.area, self.area));
        let found =
            cx.w.others_near(area)
                .find(|s| s.species != species && s.bounds.intersects(area) && !s.invisible)
                .map(|s| s.id);
        self.following = found;
        found.is_some()
    }
    /// `FollowMobGoal.canContinueToUse`.
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(at) = self
            .following
            .and_then(|id| cx.w.seen(id))
            .map(|s| s.position)
        else {
            return false;
        };
        !m.ai.nav.is_done() && m.distance_sqr(at) > self.stop * self.stop
    }
    /// `FollowMobGoal.start`.
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        self.recalc = 0;
        self.old_water = m.malus(super::path::PathType::Water);
        m.set_malus(super::path::PathType::Water, 0.0);
    }
    /// `FollowMobGoal.stop`.
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.following = None;
        m.nav_stop();
        m.set_malus(super::path::PathType::Water, self.old_water);
    }
    /// `FollowMobGoal.tick`.
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some((at, eye)) = self
            .following
            .and_then(|id| cx.w.seen(id))
            .map(|s| (s.position, s.eye_y))
        else {
            return;
        };
        if m.extra.leash.is_some() {
            return;
        }
        let max = m.max_head_x_rot();
        m.look_at_speed([at.x, eye, at.z], 10.0, max);
        self.recalc -= 1;
        if self.recalc <= 0 {
            self.recalc = reduced(10);
            let d = m.distance_sqr(at);
            if d > self.stop * self.stop {
                m.nav_move_to_entity(cx.w, [at.x, at.y, at.z], 1, self.speed);
            } else {
                m.nav_stop();
                // `distSqr <= stopDistance` (not squared, as vanilla writes it):
                // too close, so it moves away from the mob.
                if d <= self.stop {
                    let (dx, dz) = (at.x - m.position.x, at.z - m.position.z);
                    m.nav_move_to(
                        cx.w,
                        [m.position.x - dx, m.position.y, m.position.z - dz],
                        self.speed,
                    );
                }
            }
        }
    }
}
/// RestrictSunGoal: avoid sunlit nodes while it is bright outside.
#[derive(Clone, Debug)]
pub struct RestrictSun;
impl Goal for RestrictSun {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        cx.w.daylight && m.extra.head_id().is_none()
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.ai.nav.avoid_sun = true;
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.ai.nav.avoid_sun = false;
    }
}
/// `FleeSunGoal.getHidePos`: a spot within 10 blocks that the sky does not
/// see and the mob likes.
pub fn hide_pos(m: &mut Mob, w: &MobWorld) -> Option<[f64; 3]> {
    let [bx, by, bz] = block_of(m);
    for _ in 0..10 {
        let p = [
            bx + m.random.next_int_bound(20).unwrap_or(0) - 10,
            by + m.random.next_int_bound(6).unwrap_or(0) - 3,
            bz + m.random.next_int_bound(20).unwrap_or(0) - 10,
        ];
        if !w.can_see_sky(p[0], p[1], p[2]) && m.walk_target_value(w, p) < 0.0 {
            return Some([
                f64::from(p[0]) + 0.5,
                f64::from(p[1]),
                f64::from(p[2]) + 0.5,
            ]);
        }
    }
    None
}
/// FleeSunGoal: find shade while burning.
#[derive(Clone, Debug)]
pub struct FleeSun {
    pub speed: f64,
    wanted: [f64; 3],
}
impl FleeSun {
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            wanted: [0.0; 3],
        }
    }
}
impl Goal for FleeSun {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.ai.target.is_some()
            || !cx.w.daylight
            || m.fire_ticks <= 0
            || m.extra.head_id().is_some()
        {
            return false;
        }
        let [bx, by, bz] = block_of(m);
        if !cx.w.can_see_sky(bx, by, bz) {
            return false;
        }
        match hide_pos(m, cx.w) {
            Some(at) => {
                self.wanted = at;
                true
            }
            None => false,
        }
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.nav_move_to(cx.w, self.wanted, self.speed);
    }
}
/// EatBlockGoal (sheep): eat short grass or turn grass blocks to dirt.
#[derive(Clone, Debug, Default)]
pub struct EatBlock {
    tick: i32,
}
impl Goal for EatBlock {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK | JUMP
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let chance = reduced(if m.is_baby() { 50 } else { 1000 });
        let delta = super::dab::ai_step_ticks(m);
        if m.random.next_int_bound(chance).unwrap_or(chance) >= delta {
            return false;
        }
        let [x, y, z] = block_of(m);
        let here = cx.w.block_name(x, y, z);
        cx.w.has_tag("minecraft:edible_for_sheep", here)
            || cx.w.block_name(x, y - 1, z) == "minecraft:grass_block"
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.tick = reduced(40);
        m.extra.anim_ticks = 40;
        // EatBlockGoal.start: broadcastEntityEvent 10, so the head goes down
        // on every client.
        let at = [m.position.x, m.position.y, m.position.z];
        cx.events.push(MobEvent::EntityEvent {
            mob: m.id,
            event: 10,
            at,
        });
        m.nav_stop();
    }
    fn stop(&mut self, _: &mut Mob, _: &mut Cx) {
        self.tick = 0;
    }
    fn can_continue(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
        self.tick > 0
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.tick = (self.tick - 1).max(0);
        if self.tick == reduced(4) {
            let [x, y, z] = block_of(m);
            let here = cx.w.block_name(x, y, z);
            // EatBlockGoal.tick: both halves of the world change sit behind
            // MOB_GRIEFING (`ifeq 89`, `ifeq 182` in the bytecode); `Mob.ate`
            // runs either way, so wool still regrows and lambs still age up.
            if cx.w.has_tag("minecraft:edible_for_sheep", here) {
                if cx.w.can_grief(m.id) {
                    cx.events.push(MobEvent::BreakBlock {
                        pos: [x, y, z],
                        by: None,
                        drop: false,
                        breaker: None,
                    });
                }
            } else if cx.w.block_name(x, y - 1, z) == "minecraft:grass_block" {
                // The particles and the dirt `setBlock` are the same gate.
                if cx.w.can_grief(m.id) {
                    cx.events.push(MobEvent::SetBlockName {
                        mob: Some(m.id),
                        pos: [x, y - 1, z],
                        name: "minecraft:dirt",
                        effect: true,
                        flags: horizon_world::level::flags::UPDATE_CLIENTS,
                    });
                }
            } else {
                return;
            }
            // Sheep.ate can age a lamb into an adult before its normal age tick.
            // AgeableMob.setAge refreshes the box at that boundary, moving it clear of blocks.
            let (old_w, old_h, _) = m.dims();
            super::ai::ate(m, cx.events);
            m.refresh_dimensions_after(cx.w, old_w, old_h);
        }
    }
}

/// BreathAirGoal: swim up to air when the air supply runs low.
#[derive(Clone, Debug, Default)]
pub struct BreathAir;
impl BreathAir {
    /// `BreathAirGoal.findAirPosition`: `BlockPos.neighborColumn` walks the
    /// center, north, east, south and west columns, each bottom to top.
    fn air_position(
        [x, y, z]: [i32; 3],
        mut gives_air: impl FnMut([i32; 3]) -> bool,
    ) -> Option<[i32; 3]> {
        for (dx, dz) in [(0, 0), (0, -1), (1, 0), (0, 1), (-1, 0)] {
            for yy in y..=y + 8 {
                let pos = [x + dx, yy, z + dz];
                if gives_air(pos) {
                    return Some(pos);
                }
            }
        }
        None
    }
    fn find_air(m: &mut Mob, cx: &mut Cx) {
        let [x, y, z] = block_of(m);
        let d = Self::air_position([x, y, z], |[x, y, z]| {
            let s = cx.w.world.block(x, y, z);
            let f = cx.w.facts.get(s);
            (f.fluid == crate::blocks::Fluid::None || &*f.name == "minecraft:bubble_column")
                && cx
                    .w
                    .data
                    .pathfindable(s, super::data::PathComputationType::Land)
        })
        .unwrap_or([x, (m.position.y + 8.0).floor() as i32, z]);
        m.nav_move_to(
            cx.w,
            [f64::from(d[0]), f64::from(d[1] + 1), f64::from(d[2])],
            1.0,
        );
    }
}
impl Goal for BreathAir {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.air < 140
    }
    fn interruptable(&self) -> bool {
        false
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.nav_stop();
        Self::find_air(m, cx);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        Self::find_air(m, cx);
        let input = Vec3::new(
            f64::from(m.ai.xxa),
            f64::from(m.ai.yya),
            f64::from(m.ai.zza),
        );
        m.move_relative(0.02, input);
        let mut ev = Vec::new();
        m.do_move(cx.w, cx.level, &mut ev, &mut Default::default()); // the fresh gate, armed by `do_move`
        cx.events.extend(ev);
    }
}
/// TryFindLiquidGoal (water): head for nearby water when stranded on land.
#[derive(Clone, Debug, Default)]
pub struct TryFindWater {
    wanted: [f64; 3],
}
impl Goal for TryFindWater {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.on_ground || m.fluids.in_water {
            return false;
        }
        let [bx, by, bz] = block_of(m);
        for _ in 0..10 {
            let p = [
                bx + m.random.next_int_bound(20).unwrap_or(0) - 10,
                by + 2 - m.random.next_int_bound(8).unwrap_or(0),
                bz + m.random.next_int_bound(20).unwrap_or(0) - 10,
            ];
            if cx.w.fluid(p[0], p[1], p[2]) == crate::blocks::Fluid::Water {
                self.wanted = p.map(f64::from);
                return true;
            }
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.nav_move_to(cx.w, self.wanted, 1.0);
    }
}
/// The block a mob stands in (`blockPosition`).
fn block_of(m: &Mob) -> [i32; 3] {
    m.position.components().map(jmath::floor_i32)
}
/// `MoveToBlockGoal`'s shared state: search, walk to and stay at a block.
#[derive(Clone, Debug, Default)]
pub struct MoveToBlock {
    pub speed: f64,
    pub range: i32,
    pub vertical_range: i32,
    pub vertical_start: i32,
    pub next_start: i32,
    pub try_ticks: i32,
    pub max_stay: i32,
    pub reached: bool,
    pub block: [i32; 3],
}
impl MoveToBlock {
    pub fn new(speed: f64, range: i32, vertical_range: i32) -> Self {
        Self {
            speed,
            range,
            vertical_range,
            ..Default::default()
        }
    }
    /// Count down `next_start` by the elapsed AI ticks (1 when DAB is off).
    /// Returns `true` while the cooldown is still waiting.
    pub fn cooling_down(&mut self, m: &Mob) -> bool {
        if self.next_start > 0 {
            self.next_start -= super::dab::ai_step_ticks(m);
            if self.next_start >= 0 {
                return true;
            }
            self.next_start = 0;
        }
        false
    }
    /// `canUse` with a custom `nextStartTick` delay.
    pub fn can_use(
        &mut self,
        m: &mut Mob,
        w: &MobWorld,
        next: i32,
        valid: impl Fn(&MobWorld, [i32; 3]) -> bool,
    ) -> bool {
        if self.cooling_down(m) {
            return false;
        }
        self.next_start = next;
        self.find_nearest(m, w, valid)
    }
    /// `MoveToBlockGoal.findNearestBlock`: rings outward, alternating heights.
    pub fn find_nearest(
        &mut self,
        m: &Mob,
        w: &MobWorld,
        valid: impl Fn(&MobWorld, [i32; 3]) -> bool,
    ) -> bool {
        // `MoveToBlockGoal.findNearestBlock`: `mob.isWithinHome(pos) &&
        // isValidTarget(level, pos)`, home first.
        let home = m.ai.home;
        match self.walk(block_of(m), |p| {
            home.is_none_or(|(c, r)| within_home(c, r, p)) && valid(w, p)
        }) {
            Some(p) => {
                self.block = p;
                true
            }
            None => false,
        }
    }
    /// `findNearestBlock`'s walk out from `base`: the first cell `valid` takes.
    fn walk(&self, base: [i32; 3], mut valid: impl FnMut([i32; 3]) -> bool) -> Option<[i32; 3]> {
        let next = |v: i32| if v > 0 { -v } else { 1 - v };
        let mut y = self.vertical_start;
        while y <= self.vertical_range {
            for r in 0..self.range {
                let mut x = 0;
                while x <= r {
                    let mut z = if x < r && x > -r { r } else { 0 };
                    while z <= r {
                        let p = [base[0] + x, base[1] + y - 1, base[2] + z];
                        if valid(p) {
                            return Some(p);
                        }
                        z = next(z);
                    }
                    x = next(x);
                }
            }
            y = next(y);
        }
        None
    }
    /// The cells [`Self::walk`] can reach from `base`, as a box (inclusive), or
    /// `None` when it walks none.
    fn walk_bounds(&self, base: [i32; 3]) -> Option<([i32; 3], [i32; 3])> {
        if self.range <= 0 || self.vertical_start > self.vertical_range {
            return None;
        }
        // The heights go out from `vertical_start` both ways, past neither it
        // nor `vertical_range` by more than one, a block below.
        let reach = self.range - 1;
        let height = self
            .vertical_start
            .saturating_abs()
            .max(self.vertical_range.saturating_abs())
            .saturating_add(1);
        Some((
            [
                base[0].saturating_sub(reach),
                base[1].saturating_sub(height).saturating_sub(1),
                base[2].saturating_sub(reach),
            ],
            [
                base[0].saturating_add(reach),
                base[1].saturating_add(height),
                base[2].saturating_add(reach),
            ],
        ))
    }
    /// Whether [`Self::find_nearest`] may find a block whose state `matches`
    /// (its `valid` needs one): false when no section of the cells it walks
    /// holds such a state in its palette, so the walk would find nothing.
    pub fn may_find(
        &self,
        m: &Mob,
        w: &MobWorld,
        matches: impl FnMut(horizon_world::registry::BlockStateId) -> bool,
    ) -> bool {
        self.walk_bounds(block_of(m))
            .is_some_and(|(lo, hi)| w.world.may_hold(lo, hi, matches))
    }
    pub fn can_continue(&self, w: &MobWorld, valid: impl Fn(&MobWorld, [i32; 3]) -> bool) -> bool {
        self.try_ticks >= -self.max_stay && self.try_ticks <= 1200 && valid(w, self.block)
    }
    pub fn start(&mut self, m: &mut Mob, w: &MobWorld) {
        let b = self.block;
        m.nav_move_to(
            w,
            [
                f64::from(b[0]) + 0.5,
                f64::from(b[1] + 1),
                f64::from(b[2]) + 0.5,
            ],
            self.speed,
        );
        self.try_ticks = 0;
        let r = m.random.next_int_bound(1200).unwrap_or(0) + 1200;
        self.max_stay = m.random.next_int_bound(r).unwrap_or(0) + 1200;
    }
    /// `MoveToBlockGoal.tick` (accepted distance 1 from the block above).
    pub fn tick(&mut self, m: &mut Mob, w: &MobWorld) {
        self.tick_within(m, w, 1.0);
    }
    /// `MoveToBlockGoal.tick` with the goal's `acceptedDistance`.
    pub fn tick_within(&mut self, m: &mut Mob, w: &MobWorld, accepted: f64) {
        let t = [
            f64::from(self.block[0]) + 0.5,
            f64::from(self.block[1] + 1) + 0.5,
            f64::from(self.block[2]) + 0.5,
        ];
        let d2 = (m.position.x - t[0]).powi(2)
            + (m.position.y - t[1]).powi(2)
            + (m.position.z - t[2]).powi(2);
        let delta = super::dab::ai_step_ticks(m);
        if d2 >= accepted * accepted {
            self.reached = false;
            let prev = self.try_ticks;
            self.try_ticks += delta;
            if self.try_ticks.div_euclid(40) > prev.div_euclid(40) {
                m.nav_move_to(w, [t[0], t[1] - 0.5, t[2]], self.speed);
            }
        } else {
            self.reached = true;
            self.try_ticks -= delta;
        }
    }
}

#[cfg(test)]
mod breeding_variant_tests {
    use super::*;
    use crate::mobs::{BreedExperience, world::with_test_world};

    #[test]
    #[ignore = "daily"]
    fn chicken_breeding_coin_precedes_same_tick_egg_with_or_without_listener() {
        #[derive(Debug, Clone)]
        struct SeedAtBreed(Breed);
        impl Goal for SeedAtBreed {
            goal_clone!();
            fn flags(&self) -> u8 {
                MOVE | LOOK
            }
            fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
                true
            }
            fn can_continue(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
                true
            }
            fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
                m.random = horizon_core::random::EntityRandom::own(
                    horizon_core::random::LegacyRandom::new(1),
                );
                self.0.tick(m, cx);
            }
        }
        assert!(with_test_world(&[], |world, types| {
            let kind = Arc::new(types.types["minecraft:chicken"].clone());
            let mut mate = Mob::new(2, kind.clone(), Vec3::new(1.0, 64.0, 0.0), 0.0);
            mate.extra.in_love = 600;
            let partner = [mate.seen(None, &crate::items::Items::empty())];
            for asks_baby_spawn in [false, true] {
                let w = MobWorld {
                    goal_host: None,
                    asks_baby_spawn,
                    mob_drops: false,
                    others: &partner,
                    ..world.clone()
                };
                let mut parent = Mob::new(1, kind.clone(), Vec3::new(0.0, 64.0, 0.0), 0.0);
                parent.persistent = true;
                parent.extra.in_love = 600;
                parent.extra.egg_time = 1;
                parent.ai.targets.clear();
                parent.ai.goals = GoalSelector {
                    goals: vec![Wrapped {
                        priority: 2,
                        running: true,
                        goal: Box::new(SeedAtBreed(Breed {
                            speed: 1.0,
                            partner: Some(2),
                            love_time: reduced(60) - 1,
                        })),
                    }],
                    locked: [Some(0), Some(0), None, None],
                    disabled: 0,
                };
                let mut events = Vec::new();
                parent.tick(
                    &w,
                    &mut crate::health::TestLevel::new(1).level(),
                    &mut events,
                );
                assert!(events.iter().any(|event| matches!(
                    event,
                    MobEvent::Breed {
                        parent_variant: Some(true),
                        ..
                    }
                )));
                assert_eq!(parent.extra.egg_time, 8313);
                assert_eq!(parent.extra.age, 5999);
            }
        }));
    }

    #[test]
    #[ignore = "daily"]
    fn variant_and_experience_are_drawn_in_order_before_later_goal_work() {
        assert!(with_test_world(&[], |world, types| {
            for id in [
                "minecraft:pig",
                "minecraft:cow",
                "minecraft:chicken",
                "minecraft:fox",
                "minecraft:cat",
                "minecraft:wolf",
            ] {
                let kind = Arc::new(types.types[id].clone());
                let partner = [Mob::new(2, kind.clone(), Vec3::new(1.0, 64.0, 0.0), 0.0)
                    .seen(None, &crate::items::Items::empty())];
                for (ask_mods, mob_drops) in
                    [(false, true), (false, false), (true, true), (true, false)]
                {
                    let world = MobWorld {
                        goal_host: None,
                        asks_baby_spawn: ask_mods,
                        mob_drops,
                        others: &partner,
                        ..world.clone()
                    };
                    let mut parent = Mob::new(1, kind.clone(), Vec3::new(0.0, 64.0, 0.0), 0.0);
                    parent.random = horizon_core::random::EntityRandom::own(
                        horizon_core::random::LegacyRandom::new(0),
                    );
                    let mut goal = Breed {
                        speed: 1.0,
                        partner: Some(2),
                        love_time: reduced(60) - 1,
                    };
                    let mut events = Vec::new();
                    let mut test_level = crate::health::TestLevel::new(1);
                    let level = &mut test_level.level();
                    let mut cx = Cx {
                        w: &world,
                        level,
                        events: &mut events,
                    };
                    goal.tick(&mut parent, &mut cx);
                    let (choice, experience) = events
                        .iter()
                        .find_map(|event| match event {
                            MobEvent::Breed {
                                parent_variant,
                                experience,
                                ..
                            } => Some((*parent_variant, *experience)),
                            _ => None,
                        })
                        .expect("the animals breed");
                    assert_eq!(choice, Some(true), "{id}");
                    assert_eq!(
                        experience,
                        if ask_mods || id == "minecraft:fox" {
                            BreedExperience::Deferred
                        } else {
                            // Computed with an independent implementation of the documented
                            // java.util.Random algorithm, not from the game's output.
                            // Seed 0: coat is draw 1, wolf voice draw 2,
                            // XP draw 3 (bits31 = 516548029, remainder 4).
                            BreedExperience::Drawn(mob_drops.then_some(if id == "minecraft:wolf" {
                                5
                            } else {
                                3
                            }))
                        },
                        "{id}"
                    );
                    assert_eq!(
                        parent.random.state(),
                        if !ask_mods && id == "minecraft:wolf" && mob_drops {
                            67_704_983_304_270 // Java LCG seed 0, draw 3.
                        } else if !ask_mods
                            && (id == "minecraft:wolf" || (mob_drops && id != "minecraft:fox"))
                        {
                            234_029_835_660_143
                        } else {
                            205_749_139_540_596
                        },
                        "{id}"
                    );
                    if !ask_mods && mob_drops && id != "minecraft:fox" {
                        assert_eq!(
                            parent.random.next_int(),
                            if id == "minecraft:wolf" {
                                -1_690_734_402 // Java LCG seed 0, signed upper 32 bits of draw 4.
                            } else {
                                1_033_096_058
                            },
                            "{id}: same-tick later draw"
                        );
                    }
                }
            }
        }));
    }
}

#[cfg(test)]
mod eat_block_tests {
    use super::*;
    use crate::mobs::world::with_built_test_world_rules;

    #[test]
    #[ignore = "daily"]
    fn a_lamb_that_grows_up_grazing_moves_clear_of_the_fence() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            let grass = registry.default_state("minecraft:grass_block").unwrap();
            let fence = registry.default_state("minecraft:oak_fence").unwrap();
            let tuft = registry.default_state("minecraft:short_grass").unwrap();
            world.set(8, 63, 8, grass).unwrap();
            world.set(9, 63, 8, grass).unwrap();
            world.set(8, 64, 8, fence).unwrap();
            world.set(9, 64, 8, tuft).unwrap();
        };
        let ran = with_built_test_world_rules(&[], false, true, build, |w, types| {
            let kind = Arc::new(types.types["minecraft:sheep"].clone());
            let mut level = crate::health::TestLevel::new(0);
            // Inside the fence block the lamb grazes the block below. In the
            // adjacent block it eats short grass. Both fit until it grows.
            for x in [8.85, 9.0] {
                let mut m = Mob::new(1, kind.clone(), Vec3::new(x, 64.0, 8.5), 0.0);
                m.age = 20;
                m.extra.age = -600;
                let mut cx = Cx {
                    w,
                    level: &mut level.level(),
                    events: &mut Vec::new(),
                };
                let mut goal = EatBlock::default();
                goal.start(&mut m, &mut cx);
                while goal.can_continue(&mut m, &mut cx) {
                    goal.tick(&mut m, &mut cx);
                }
                assert_eq!(m.extra.age, 0);
                // East face at 8.625 plus the adult's half width of 0.45.
                assert!(
                    (m.position.x - 9.075).abs() < 1.0e-6,
                    "{x} -> {:?}",
                    m.position
                );
            }
        });
        assert!(ran, "vanilla data is missing");
    }

    /// A sheep on a wide grass shelf, ticked long enough for its `EatBlockGoal`
    /// (1 in 1000 a tick) to fire several times: every event it pushed, with
    /// the `mob_griefing` game rule at `griefing` and `mob_drops` on. `tufts`
    /// puts short grass at the sheep's own feet, so the goal takes the
    /// `destroyBlock` half; without it the sheep stands on the grass and takes
    /// the grass-to-dirt half.
    fn sheep_events(griefing: bool, tufts: bool) -> Option<Vec<MobEvent>> {
        sheep_events_hooked(griefing, tufts, None)
    }

    fn sheep_events_hooked(
        griefing: bool,
        tufts: bool,
        hooks: Option<&dyn crate::mobs::MobHooks>,
    ) -> Option<Vec<MobEvent>> {
        let mut out = None;
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            let grass = registry.default_state("minecraft:grass_block").unwrap();
            let tuft = registry.default_state("minecraft:short_grass").unwrap();
            for cx in -3..3 {
                for cz in -3..3 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -8..=8 {
                for z in -8..=8 {
                    world.set(x, 63, z, grass).unwrap();
                    if tufts {
                        world.set(x, 64, z, tuft).unwrap();
                    }
                }
            }
        };
        with_built_test_world_rules(&[], griefing, true, build, |w, types| {
            let mut hooked = w.clone();
            hooked.mob_hooks = hooks;
            let w = &hooked;
            let kind = Arc::new(types.types["minecraft:sheep"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            let mut events = Vec::new();
            for _ in 0..6000 {
                crate::mobs::ai::tick(&mut m, w, level, &mut events);
            }
            out = Some(events);
        });
        out
    }

    /// `EatBlockGoal.tick` puts the `levelEvent` + `setBlock` behind
    /// `MOB_GRIEFING` and leaves `Mob.ate` outside it, so with the rule off the
    /// goal still runs (`EntityEvent` 10) and still shears the coat, and the
    /// grass stays.
    #[test]
    #[ignore = "daily"]
    fn the_eat_goal_turns_grass_to_dirt_only_with_mob_griefing() {
        let Some(on) = sheep_events(true, false) else {
            return;
        };
        let Some(off) = sheep_events(false, false) else {
            return;
        };
        let dirt = |events: &[MobEvent]| {
            events
                .iter()
                .filter(|e| matches!(e, MobEvent::SetBlockName { name, .. } if *name == "minecraft:dirt"))
                .count()
        };
        let ate = |events: &[MobEvent]| {
            events
                .iter()
                .filter(|e| matches!(e, MobEvent::EntityEvent { event: 10, .. }))
                .count()
        };
        assert!(dirt(&on) > 0, "mob_griefing on: {}", dirt(&on));
        assert_eq!(dirt(&off), 0, "mob_griefing off must leave the grass alone");
        assert!(ate(&off) > 0, "the goal still runs with the rule off");
    }

    /// Grants griefing to mob 1 only: what a mod's `entity_mob_griefing` does.
    struct GriefFor1;
    impl crate::mobs::MobHooks for GriefFor1 {
        fn enderman_anger_suppressed(&self, _: u32, _: &crate::mobs::PlayerView) -> bool {
            false
        }
        fn can_grief(&self, mob: u32, rule: bool) -> bool {
            rule || mob == 1
        }
        fn grief_hooked(&self) -> bool {
            true
        }
        fn living_visibility(&self, _: &crate::mobs::PlayerView, _: u32, visibility: f64) -> f64 {
            visibility
        }
    }

    /// NeoForge's `canEntityGrief`: with the rule off, a mod's yes for this
    /// sheep lets it eat the grass (and only through `MobWorld::can_grief`).
    #[test]
    #[ignore = "daily"]
    fn a_mods_grief_answer_overrides_the_rule_for_its_mob() {
        let Some(off) = sheep_events_hooked(false, false, Some(&GriefFor1)) else {
            return;
        };
        let dirt = off
            .iter()
            .filter(
                |e| matches!(e, MobEvent::SetBlockName { name, .. } if *name == "minecraft:dirt"),
            )
            .count();
        assert!(dirt > 0, "the hook's yes eats the grass with the rule off");
    }

    /// The edible half of the same gate (`ifeq 89` skips
    /// `Level.destroyBlock(pos, false)`): short grass at the sheep's feet
    /// disappears with the rule on and stays with it off, while the goal eats
    /// either way.
    #[test]
    #[ignore = "daily"]
    fn the_eat_goal_breaks_short_grass_only_with_mob_griefing() {
        let Some(on) = sheep_events(true, true) else {
            return;
        };
        let Some(off) = sheep_events(false, true) else {
            return;
        };
        let bitten = |events: &[MobEvent]| {
            events
                .iter()
                .filter(|e| matches!(e, MobEvent::BreakBlock { drop: false, .. }))
                .count()
        };
        let ate = |events: &[MobEvent]| {
            events
                .iter()
                .filter(|e| matches!(e, MobEvent::EntityEvent { event: 10, .. }))
                .count()
        };
        assert!(bitten(&on) > 0, "mob_griefing on: {}", bitten(&on));
        assert_eq!(
            bitten(&off),
            0,
            "mob_griefing off must leave the tufts alone"
        );
        assert!(ate(&off) > 0, "the goal still runs with the rule off");
    }
}

#[cfg(test)]
mod built_by_player_tests {
    use super::*;

    /// A mob of `species`, from a made-up type.
    fn mob(species: Species) -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        Arc::make_mut(&mut kind).species = species;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    /// `IronGolem.canAttack`: only a golem a player built spares players, so
    /// the save restore drops that target (`Mob.asValidTarget`) while another
    /// mob's `PlayerCreated` byte means nothing.
    #[test]
    fn only_a_golem_spares_the_player_that_built_it() {
        let mut built = mob(Species::IronGolem);
        built.extra.player_created = true;
        assert!(built.built_by_player());
        assert!(!mob(Species::IronGolem).built_by_player());
        let mut zombie = mob(Species::Zombie);
        zombie.extra.player_created = true;
        assert!(!zombie.built_by_player());
    }

    #[test]
    fn pets_and_horses_are_tamable_but_an_allay_is_not() {
        for s in [
            Species::Wolf,
            Species::Parrot,
            Species::Horse,
            Species::Camel,
        ] {
            assert!(mob(s).is_tamable(), "{s:?}");
        }
        for s in [Species::Allay, Species::Fox, Species::Zombie] {
            assert!(!mob(s).is_tamable(), "{s:?}");
        }
    }
}

#[cfg(test)]
mod remove_all_tests {
    use super::*;
    use crate::mobs::world::with_built_test_world_rules;

    /// A goal that always wants to walk and leaves a mark while it runs, so
    /// `removeAllGoals` has one running to stop.
    #[derive(Clone, Debug)]
    struct Walk;
    impl Goal for Walk {
        goal_clone!();
        fn flags(&self) -> u8 {
            MOVE
        }
        fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
            true
        }
        fn start(&mut self, m: &mut Mob, _: &mut Cx) {
            m.ai.panicking = true;
        }
        fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
            m.ai.panicking = false;
        }
        fn name(&self) -> &'static str {
            "Walk"
        }
    }

    /// `removeAllGoals` stops a running goal before it goes, frees the flag
    /// lock it held, and moves the locks behind the removed one, so the next
    /// tick still finds the survivor that kept its place.
    #[test]
    #[ignore = "daily"]
    fn remove_all_stops_the_running_goal_and_moves_the_locks() {
        let ran = with_built_test_world_rules(
            &[],
            true,
            true,
            |_, _| {},
            |w, types| {
                let kind = Arc::new(types.types["minecraft:zombie"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                // `Mob::new` registered the species' own goals; only the ones
                // this test adds matter here.
                let mut goals = {
                    let mut goals = std::mem::take(&mut m.ai.goals);
                    goals.clear();
                    goals
                };
                goals.add(0, Float);
                goals.add(1, Walk);
                let mut test_level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                {
                    let mut cx = Cx {
                        w,
                        level: &mut test_level.level(),
                        events: &mut events,
                    };
                    goals.tick(&mut m, &mut cx);
                    // The Walk runs; Float needs water the empty world has none of.
                    assert_eq!(
                        goals.entries().collect::<Vec<_>>(),
                        vec![(0, "Float", false), (1, "Walk", true)]
                    );
                    assert!(m.ai.panicking);
                    // The Walk before it goes: its lock index moves with the list.
                    let removed = goals.remove_all(|g| g.name() == "Float", &mut m, &mut cx);
                    assert_eq!(removed, 1);
                    // A stale lock would point past the list's end here.
                    goals.tick(&mut m, &mut cx);
                    assert_eq!(goals.entries().collect::<Vec<_>>(), vec![(1, "Walk", true)]);
                    // The running Walk's own removal stops it.
                    let removed = goals.remove_all(|g| g.name() == "Walk", &mut m, &mut cx);
                    assert_eq!(removed, 1);
                }
                assert!(!m.ai.panicking);
                assert_eq!(goals.entries().count(), 0);
                m.ai.goals = goals;
            },
        );
        assert!(ran, "the test world's resources are missing");
    }
}
#[cfg(test)]
mod avoid_entity_targeting_tests {
    use super::*;
    use crate::mobs::world::test_player;
    use crate::mobs::world::{with_built_test_world, with_test_world};

    /// `(the player is inside the plain distance range, the goal picks them)`.
    /// The wall stands at z 5..6, between the rabbit at z 0.5 and the player at
    /// z 10.5, so sight is the only thing that changes between the two.
    fn target(difficulty: u8, wall: bool) -> Option<(bool, bool)> {
        let build = move |world: &mut crate::world::World,
                          registry: &horizon_world::registry::BlockRegistry| {
            for cx in -1..1 {
                for cz in -1..1 {
                    world.chunks.insert(
                        (cx, cz),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                    );
                }
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -4..5 {
                for z in -4..15 {
                    world.set(x, 64, z, stone).unwrap();
                }
            }
            if wall {
                for x in -4..5 {
                    for y in 65..68 {
                        for z in 5..7 {
                            world.set(x, y, z, stone).unwrap();
                        }
                    }
                }
            }
        };
        let mut out = None;
        let ran = with_built_test_world(&[], build, |w, types| {
            let mut world = w.clone();
            world.difficulty = super::super::spawning::LocalDifficulty::new(difficulty, 0, 0, 0.0);
            let player = test_player(Vec3::new(0.5, 65.0, 10.5));
            world.player = Some(player.clone());
            let mut m = Mob::new(
                1,
                Arc::new(types.types["minecraft:rabbit"].clone()),
                Vec3::new(0.5, 65.0, 0.5),
                0.0,
            );
            let mut goal = AvoidEntity::new(Avoid::Player, 20.0, 1.0, 1.0);
            let mut test_level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let in_range = m.distance_sqr(player.position) <= 20.0 * 20.0;
            out = Some((in_range, goal.avoid_target(&mut m, &mut cx).is_some()));
        });
        ran.then_some(out).flatten()
    }

    /// The species arm reads the species' slots in nearest-first order and
    /// stops once a candidate is past `max_dist`: a closer non-species mob is
    /// skipped, the nearest visible wolf is chosen, and a wolf only inside
    /// the box corner (past max distance) is not chosen.
    #[test]
    #[ignore = "daily"]
    fn a_species_avoid_search_reads_the_species_slots_without_changing_the_decision() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            for cx in -1..1 {
                for cz in -1..1 {
                    world.chunks.insert(
                        (cx, cz),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                    );
                }
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -12..13 {
                for z in -12..13 {
                    world.set(x, 64, z, stone).unwrap();
                }
            }
        };
        let mut outcomes = None;
        let ran = with_built_test_world(&[], build, |w, types| {
            let items = w.items.expect("items");
            let mut world = w.clone();
            let kind = |id: &str| Arc::new(types.types[id].clone());
            let seen = |id: u32, species: &str, at: Vec3| {
                Mob::new(id, kind(species), at, 0.0).seen(None, items)
            };
            let mut m = Mob::new(1, kind("minecraft:rabbit"), Vec3::new(0.5, 65.0, 0.5), 0.0);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut goal = AvoidEntity::new(Avoid::Species(vec![Species::Wolf]), 10.0, 1.0, 1.0);
            let mut run = |goal: &mut AvoidEntity, world: &MobWorld<'_>| {
                let mut cx = Cx {
                    w: world,
                    level: &mut level.level(),
                    events: &mut events,
                };
                (goal.avoid_target(&mut m, &mut cx), goal.found)
            };

            // A cow is closer than either wolf; the nearest visible wolf wins.
            let first = vec![
                seen(2, "minecraft:cow", Vec3::new(0.5, 65.0, 1.5)),
                seen(3, "minecraft:wolf", Vec3::new(0.5, 65.0, 5.5)),
                seen(4, "minecraft:wolf", Vec3::new(0.5, 65.0, 9.5)),
            ];
            let slots = crate::mobs::species_slots::SpeciesSlots::new(&first);
            world.others = &first;
            world.species_slots = Some(&slots);
            let picked = run(&mut goal, &world);

            // A wolf at the box corner is within the axis range but past the
            // 10-block Euclidean range: the search stops before testing it.
            let corner = vec![seen(5, "minecraft:wolf", Vec3::new(8.5, 65.0, 8.5))];
            let slots = crate::mobs::species_slots::SpeciesSlots::new(&corner);
            world.others = &corner;
            world.species_slots = Some(&slots);
            let too_far = run(&mut goal, &world);
            outcomes = Some((picked, too_far));
        });
        if !ran {
            return;
        }
        let (picked, too_far) = outcomes.unwrap();
        assert_eq!(picked, (Some(Vec3::new(0.5, 65.0, 5.5)), Some(3)));
        assert_eq!(too_far, (None, None));
    }

    /// `Sensing.hasLineOfSight`: the player is ten blocks away, well inside the
    /// 20 block range, but the wall is between them, so the goal must not pick
    /// them (it did before: only the distance was checked).
    #[test]
    #[ignore = "daily"]
    fn a_rabbit_does_not_flee_a_player_behind_a_wall() {
        if let Some((in_range, picked)) = target(2, true) {
            assert!(in_range, "the player is inside the plain distance range");
            assert!(!picked, "the rabbit picked a player it cannot see");
        }
    }

    /// `LivingEntity.canAttack`: in Peaceful no player is a target at all, so
    /// the goal does not pick them even in plain sight.
    #[test]
    #[ignore = "daily"]
    fn a_rabbit_does_not_flee_in_peaceful() {
        if let Some((in_range, picked)) = target(0, false) {
            assert!(in_range, "the player is inside the plain distance range");
            assert!(!picked, "the rabbit picked a player in Peaceful");
        }
    }

    /// The control: the same world on normal difficulty with nothing in the way
    /// still picks the player.
    #[test]
    #[ignore = "daily"]
    fn a_rabbit_flees_a_player_it_can_see() {
        if let Some((in_range, picked)) = target(2, false) {
            assert!(in_range, "the player is inside the plain distance range");
            assert!(picked, "the rabbit ignored a player in the open");
        }
    }

    /// Upstream's visibility regression, also through the selected-guest path.
    #[test]
    #[ignore = "daily"]
    fn an_invisible_player_tempts_only_within_two_blocks() {
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:cow"].clone());
            for guest in [false, true] {
                for (invisible, x) in [(false, 5.5), (true, 5.5), (true, 1.5)] {
                    let mut world = w.clone();
                    let mut p = test_player(Vec3::new(x, 64.0, 0.5));
                    p.main_hand = Some("minecraft:wheat".into());
                    p.invisible = invisible;
                    let selection = super::super::player_selection::PlayerSelection::new(
                        vec![super::super::player_selection::TickPlayer {
                            entity_id: 42,
                            connection: Some(7),
                            view: p.clone(),
                        }],
                        Some(42),
                    )
                    .unwrap();
                    world.player = Some(if guest {
                        test_player(Vec3::new(100.0, 64.0, 0.5))
                    } else {
                        p
                    });
                    world.player_selection = guest.then_some(&selection);
                    let mut m = Mob::new(1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
                    m.ai.goals.add(
                        3,
                        Tempt::new(1.25, Arc::from(vec!["minecraft:wheat".to_string()]), false),
                    );
                    let mut level = crate::health::TestLevel::new(0);
                    let mut events = Vec::new();
                    let mut cx = Cx {
                        w: &world,
                        level: &mut level.level(),
                        events: &mut events,
                    };
                    let mut goals = std::mem::take(&mut m.ai.goals);
                    goals.tick(&mut m, &mut cx);
                    outcomes.push(goals.is_running("Tempt"));
                }
            }
        }) {
            return;
        }
        assert_eq!(outcomes, vec![true, false, true, true, false, true]);
    }

    /// `TemptGoal` finds its player with `TargetingConditions.forNonCombat()`,
    /// which never picks a spectator: a spectator holding wheat does not tempt
    /// an animal.
    #[test]
    #[ignore = "daily"]
    fn a_spectator_does_not_tempt_an_animal() {
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:cow"].clone());
            for spectator in [false, true] {
                let mut world = w.clone();
                let mut p = test_player(Vec3::new(2.5, 64.0, 0.5));
                p.main_hand = Some("minecraft:wheat".into());
                p.spectator = spectator;
                world.player = Some(p);
                let mut m = Mob::new(1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.ai.goals.add(
                    3,
                    Tempt::new(1.25, Arc::from(vec!["minecraft:wheat".to_string()]), false),
                );
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(&mut m, &mut cx);
                outcomes.push(goals.is_running("Tempt"));
                m.ai.goals = goals;
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "a survival player tempts; a spectator does not"
        );
    }

    /// `LookAtPlayerGoal`'s player targeting runs over `EntitySelector.notRiding(mob)`:
    /// a pig does not look at the player riding it, while the same player standing
    /// a block off is its look target.
    #[test]
    #[ignore = "daily"]
    fn a_mob_does_not_look_at_the_player_riding_it() {
        let mut out = Vec::new();
        let ran = with_test_world(&[], |w, types| {
            for riding in [false, true] {
                let mut m = Mob::new(
                    1,
                    Arc::new(types.types["minecraft:pig"].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                let mut player = test_player(Vec3::new(0.5, 64.0, 1.5));
                player.passenger = riding;
                player.riding_vehicle = riding.then_some(m.id);
                let world = crate::mobs::MobWorld {
                    player: Some(player),
                    ..w.clone()
                };
                m.ai.goals.add(1, LookAtPlayer::new(6.0).probability(1.0));
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut level.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(&mut m, &mut cx);
                out.push(goals.is_running("LookAtPlayer"));
                m.ai.goals = goals;
            }
        });
        if !ran {
            return;
        }
        assert_eq!(
            out,
            vec![true, false],
            "a player beside the pig is looked at; the one riding it is not"
        );
    }
}

#[cfg(test)]
#[path = "panic_tests.rs"]
mod panic_tests;

#[cfg(test)]
mod peaceful_targets_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};

    /// `LivingEntity.canAttack` / `TargetingConditions.test`: in Peaceful a
    /// hurt wolf neither takes its attacker (a player) as target nor picks one
    /// by sight, while at Normal it does.
    #[test]
    #[ignore = "daily"]
    fn peaceful_mobs_never_target_the_player() {
        assert!(
            with_test_world(&[], |w, types| {
                let mut w = w.clone();
                w.player = Some(test_player(Vec3::new(2.5, 64.0, 0.5)));
                let kind = Arc::new(types.types["minecraft:wolf"].clone());
                let mut wolf = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                wolf.ai.last_hurt_by = Some(Who::Player);
                wolf.ai.last_hurt_by_time = 5;
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &w,
                    level,
                    events: &mut events,
                };
                assert!(
                    HurtByTarget::default().can_use(&mut wolf, &mut cx),
                    "normal"
                );
                assert!(wolf.can_target_player(&w, 16.0, false), "normal");

                let mut peaceful = w.clone();
                peaceful.difficulty = crate::mobs::spawning::LocalDifficulty::new(0, 18000, 0, 0.0);
                let mut cx = Cx {
                    w: &peaceful,
                    level,
                    events: &mut events,
                };
                assert!(
                    !HurtByTarget::default().can_use(&mut wolf, &mut cx),
                    "peaceful"
                );
                assert!(!wolf.can_target_player(&peaceful, 16.0, false), "peaceful");
                assert!(!wolf.can_keep_target_player(&peaceful, 16.0), "peaceful");
            }),
            "vanilla data is missing"
        );
    }

    /// `TargetingConditions.forCombat().test` for the player: an invulnerable
    /// player (the `Invulnerable` flag or its window) is no combat target,
    /// as a creative one is not.
    #[test]
    #[ignore = "daily"]
    fn an_invulnerable_player_is_no_for_combat_target() {
        assert!(
            with_test_world(&[], |w, types| {
                let mut w = w.clone();
                w.player = Some(test_player(Vec3::new(2.5, 64.0, 0.5)));
                let kind = Arc::new(types.types["minecraft:wolf"].clone());
                let mut wolf = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                assert!(wolf.can_target_player(&w, 16.0, false), "normal");

                let mut covered = w.clone();
                covered.player.as_mut().unwrap().invulnerable = true;
                assert!(
                    !wolf.can_target_player(&covered, 16.0, false),
                    "invulnerable"
                );
            }),
            "vanilla data is missing"
        );
    }

    /// `TargetingConditions.forCombat().test` asks `LivingEntity.canAttack`, which refuses a mob
    /// that is `Entity.isInvulnerable`: `NearestAttackableTargetGoal` and `HurtByTargetGoal`
    /// never take one, `TargetGoal.canContinueToUse` drops a target that becomes one, and
    /// `AvoidEntityGoal` does not flee one.
    #[test]
    #[ignore = "daily"]
    fn goals_leave_an_invulnerable_mob_alone() {
        let mut targets = Vec::new();
        let mut flees = Vec::new();
        let ran = with_test_world(&[], |w, types| {
            let mob = |id: u32, name: &str, x: f64| {
                let kind = Arc::new(types.types[name].clone());
                Mob::new(id, kind, Vec3::new(x, 64.0, 0.5), 0.0)
            };
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            for hurt_by in [false, true] {
                // Whether the cow is invulnerable at each of the zombie's two goal ticks.
                for flags in [[false, false], [false, true], [true, true]] {
                    let mut zombie = mob(1, "minecraft:zombie", 0.5);
                    let mut goals = GoalSelector::default();
                    if hurt_by {
                        zombie.ai.last_hurt_by = Some(Who::Mob(2));
                        zombie.ai.last_hurt_by_time = 5;
                        goals.add(1, HurtByTarget::default());
                    } else {
                        goals.add(1, NearestTarget::species(&[Species::Cow], true).interval(0));
                    }
                    let mut cow = mob(2, "minecraft:cow", 2.5);
                    targets.push(flags.map(|invulnerable| {
                        cow.invulnerable_flag = invulnerable;
                        let seen = [cow.seen(None, &crate::items::Items::empty())];
                        let world = MobWorld {
                            others: &seen,
                            ..w.clone()
                        };
                        let mut cx = Cx {
                            w: &world,
                            level: &mut level.level(),
                            events: &mut events,
                        };
                        goals.tick(&mut zombie, &mut cx);
                        zombie.ai.target
                    }));
                }
            }
            for invulnerable in [false, true] {
                let mut creeper = mob(1, "minecraft:creeper", 0.5);
                let mut cat = mob(2, "minecraft:cat", 2.5);
                cat.invulnerable_flag = invulnerable;
                let seen = [cat.seen(None, &crate::items::Items::empty())];
                let world = MobWorld {
                    others: &seen,
                    ..w.clone()
                };
                let mut cx = Cx {
                    w: &world,
                    level: &mut level.level(),
                    events: &mut events,
                };
                let mut goal = AvoidEntity::new(Avoid::Species(vec![Species::Cat]), 6.0, 1.0, 1.2);
                flees.push(goal.avoid_target(&mut creeper, &mut cx).is_some());
            }
        });
        assert!(ran, "vanilla data is missing");
        let cow = Some(Who::Mob(2));
        let expected = [[cow, cow], [cow, None], [None, None]];
        assert_eq!(targets, [expected; 2].concat());
        assert_eq!(flees, [true, false]);
    }

    /// `Mob.canAttack` refuses a Ghast, and `HurtByTargetGoal.canUse` ends
    /// with `canAttack(lastHurtByMob)`: a ghast's fireball is not retaliated.
    #[test]
    #[ignore = "daily"]
    fn a_hurt_mob_does_not_retaliate_against_a_ghast() {
        let mut seen = None;
        assert!(
            with_test_world(&[], |_, types| {
                let mob = |id: u32, name: &str, at: Vec3| {
                    Mob::new(id, Arc::new(types.types[name].clone()), at, 0.0)
                };
                let ghast = mob(2, "minecraft:ghast", Vec3::new(2.5, 64.0, 0.5));
                let zombie = mob(3, "minecraft:zombie", Vec3::new(3.5, 64.0, 0.5));
                seen = Some([
                    ghast.seen(None, &crate::items::Items::empty()),
                    zombie.seen(None, &crate::items::Items::empty()),
                ]);
            }),
            "vanilla data is missing"
        );
        let Some(seen) = seen else { return };
        assert!(
            with_test_world(&seen, |w, types| {
                let kind = Arc::new(types.types["minecraft:cow"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                m.ai.last_hurt_by = Some(Who::Mob(2));
                m.ai.last_hurt_by_time = 5;
                assert!(
                    !HurtByTarget::default().can_use(&mut m, &mut cx),
                    "a ghast is not a valid attacker to retaliate against"
                );
                m.ai.last_hurt_by = Some(Who::Mob(3));
                m.ai.last_hurt_by_time = 6;
                assert!(
                    HurtByTarget::default().can_use(&mut m, &mut cx),
                    "a zombie attacker is retaliated against"
                );
            }),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod hurt_by_ally_tests {
    use super::*;
    use crate::health::TestLevel;
    use crate::mobs::world::with_test_world;

    fn with_hurt_zombie<const N: usize>(
        others: [(u32, f64); N],
        red_team: [u32; 2],
        check: impl FnOnce(&mut HurtByTarget, &mut Mob, &mut Cx<'_, '_, '_>),
    ) {
        assert!(
            with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:zombie"].clone());
                let seen = others.map(|(id, x)| {
                    Mob::new(id, kind.clone(), Vec3::new(x, 64.0, 0.5), 0.0)
                        .seen(None, &crate::items::Items::empty())
                });
                let mut board = crate::scoreboard::Scoreboard::default();
                board.add_team("red");
                let red = board.teams.iter().find(|team| team.name == "red");
                let mut w = w.clone();
                w.others = &seen;
                w.teams = Arc::new(crate::mobs::Teams {
                    player: None,
                    mobs: red_team
                        .into_iter()
                        .filter_map(|id| Some((id, red?)))
                        .collect(),
                });
                let mut victim = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                victim.ai.last_hurt_by = Some(Who::Mob(2));
                victim.ai.last_hurt_by_time = 5;
                let mut goal = HurtByTarget::new().alert();
                let mut level = TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &w,
                    level: &mut level.level(),
                    events: &mut events,
                };
                check(&mut goal, &mut victim, &mut cx);
            }),
            "vanilla data is missing"
        );
    }

    /// `HurtByTargetGoal.canUse` refuses an attacker on the victim's scoreboard team before
    /// `alertOthers`, so a team mate's hit neither starts retaliation nor wakes nearby allies.
    #[test]
    #[ignore = "daily"]
    fn a_hurt_mob_does_not_retaliate_against_a_scoreboard_ally_or_alert_others() {
        with_hurt_zombie([(2, 2.5), (3, 3.5)], [1, 2], |goal, victim, cx| {
            assert!(!goal.can_use(victim, cx));
            assert_eq!(victim.ai.target, None);
            assert!(cx.events.is_empty());
        });
    }

    /// `HurtByTargetGoal.alertOthers` skips recipients allied with the attacker, while
    /// an unaffiliated recipient still receives the attacker's target.
    #[test]
    #[ignore = "daily"]
    fn alert_others_skips_the_attackers_scoreboard_allies() {
        with_hurt_zombie(
            [(2, 2.5), (3, 3.5), (4, 4.5)],
            [2, 3],
            |goal, victim, cx| {
                assert!(goal.can_use(victim, cx));
                goal.start(victim, cx);
                let alerted: Vec<_> = cx
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        MobEvent::SetTarget {
                            mob,
                            target: Who::Mob(2),
                            ..
                        } => Some(*mob),
                        _ => None,
                    })
                    .collect();
                assert_eq!(alerted, [4]);
            },
        );
    }
}
#[cfg(test)]
mod move_to_block_tests {
    use super::MoveToBlock;

    /// Every cell the walk tries lies in the box `may_find` asks the
    /// palettes about, for the ranges the goals use and odd ones; and the
    /// walk stops at the first cell it is given.
    #[test]
    fn the_walk_stays_in_its_bounds() {
        for range in [-1, 0, 1, 2, 8, 24] {
            for vertical_range in [-2, 0, 1, 2, 3, 6] {
                for vertical_start in [-3, -1, 0, 1, 2] {
                    let goal = MoveToBlock {
                        range,
                        vertical_range,
                        vertical_start,
                        ..Default::default()
                    };
                    for base in [[0, 64, 0], [-17, -60, 31], [100, 319, -100]] {
                        let bounds = goal.walk_bounds(base);
                        let mut walked = 0;
                        let found = goal.walk(base, |p| {
                            walked += 1;
                            let (lo, hi) = bounds.expect("a walk with no bounds");
                            assert!((0..3).all(|a| lo[a] <= p[a] && p[a] <= hi[a]), "{p:?}");
                            false
                        });
                        assert_eq!(found, None);
                        assert_eq!(
                            walked > 0,
                            bounds.is_some(),
                            "{range} {vertical_range} {vertical_start}"
                        );
                    }
                }
            }
        }
        let goal = MoveToBlock::new(1.0, 24, 2);
        assert_eq!(goal.walk([5, 64, 5], |_| true), Some([5, 63, 5]));
    }

    /// `MoveToBlockGoal.findNearestBlock`: a cell counts only when it is
    /// within the mob's home (`isWithinHome`) and valid, so a mob with a
    /// home (a leashed one) is never sent to a valid block outside its
    /// radius, while a homeless mob still finds that same block.
    #[test]
    #[ignore = "daily"]
    fn the_search_stays_within_the_mobs_home() {
        use crate::mobs::world::with_test_world;
        use crate::mobs::{Mob, sensor_scan_tests};
        use horizon_core::geometry::Vec3;
        assert!(
            with_test_world(&[], |w, _| {
                let kind = sensor_scan_tests::kind();
                let mob = |home: Option<([i32; 3], i32)>| {
                    let mut m = Mob::new(1, kind.clone(), Vec3::new(20.5, 64.0, 0.5), 0.0);
                    m.ai.home = home;
                    m
                };
                // The only valid cell is the mob's own, 20 from the home centre.
                let own_cell = |_: &crate::mobs::MobWorld, p: [i32; 3]| p == [20, 63, 0];
                let mut goal = MoveToBlock::new(1.0, 24, 1);
                assert!(
                    !goal.find_nearest(&mob(Some(([0, 64, 0], 6))), w, own_cell),
                    "the valid cell outside the home radius is not taken"
                );
                let mut goal = MoveToBlock::new(1.0, 24, 1);
                assert!(
                    goal.find_nearest(&mob(None), w, own_cell),
                    "with no home the same cell is taken"
                );
                let mut goal = MoveToBlock::new(1.0, 24, 1);
                assert!(
                    goal.find_nearest(&mob(Some(([0, 64, 0], 6))), w, |_, p| p == [5, 63, 0]),
                    "a valid cell inside the home radius is taken"
                );
                assert_eq!(goal.block, [5, 63, 0]);
            }),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod visibility_hook_tests {
    use crate::mobs::world::{test_player, with_test_world};
    use crate::mobs::{Mob, MobHooks, PlayerView};
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    /// A mod's `living_visibility`: a quarter as visible to mob 1, a
    /// hundred times as visible to anyone else.
    struct Scale;
    impl MobHooks for Scale {
        fn enderman_anger_suppressed(&self, _: u32, _: &PlayerView) -> bool {
            false
        }
        fn can_grief(&self, _: u32, rule: bool) -> bool {
            rule
        }
        fn grief_hooked(&self) -> bool {
            false
        }
        fn living_visibility(&self, _: &PlayerView, looking: u32, visibility: f64) -> f64 {
            if looking == 1 {
                visibility * 0.25
            } else {
                visibility * 100.0
            }
        }
    }

    /// NeoForge's `LivingVisibilityEvent` scales the range a targeting check
    /// sees the player from, and `getVisibilityPercent` clamps it to 10.
    #[test]
    #[ignore = "daily"]
    fn a_mods_visibility_scales_the_targeting_range() {
        assert!(
            with_test_world(&[], |w, types| {
                let mut w = w.clone();
                let kind = Arc::new(types.types["minecraft:zombie"].clone());
                let mut near = Mob::new(1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
                let mut far = Mob::new(2, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                w.player = Some(test_player(Vec3::new(10.5, 64.0, 0.5)));
                assert!(near.can_see_player_through_walls(&w, 16.0));
                w.mob_hooks = Some(&Scale);
                assert!(
                    !near.can_see_player_through_walls(&w, 16.0),
                    "16 x 0.25 = 4 blocks"
                );
                // x100 clamps to 10: 160 blocks.
                w.player = Some(test_player(Vec3::new(150.5, 64.0, 0.5)));
                assert!(far.can_see_player_through_walls(&w, 16.0));
                w.player = Some(test_player(Vec3::new(170.5, 64.0, 0.5)));
                assert!(!far.can_see_player_through_walls(&w, 16.0));
            }),
            "vanilla data is missing"
        );
    }

    /// A worn head's `mob_visibility` halves the range only for the types
    /// vanilla names: a zombie head fools a zombie, not a husk, and a
    /// skeleton skull a skeleton, not a stray.
    #[test]
    #[ignore = "daily"]
    fn a_worn_head_hides_the_player_only_from_its_own_type() {
        assert!(
            with_test_world(&[], |w, types| {
                let mut w = w.clone();
                let mob = |id, name: &str| {
                    let kind = Arc::new(types.types[name].clone());
                    Mob::new(id, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
                };
                let items = w.items.expect("the item table");
                let wearing = |head: &str| {
                    let mut p = test_player(Vec3::new(10.5, 64.0, 0.5));
                    p.head = Some(head.into());
                    let mut armor = [None, None, None, None];
                    armor[0] = Some(crate::items::ItemStack::new(head, 1));
                    p.mob_visibility = crate::mobs::visibility::player_worn(
                        items,
                        None,
                        None,
                        &armor,
                        &Default::default(),
                    );
                    p
                };
                // 16 blocks, halved to 8: the player 10 blocks away is unseen.
                for (looking, head, hidden) in [
                    ("minecraft:zombie", "minecraft:zombie_head", true),
                    ("minecraft:husk", "minecraft:zombie_head", false),
                    ("minecraft:skeleton", "minecraft:skeleton_skull", true),
                    ("minecraft:stray", "minecraft:skeleton_skull", false),
                    ("minecraft:creeper", "minecraft:creeper_head", true),
                    ("minecraft:piglin_brute", "minecraft:piglin_head", true),
                    ("minecraft:zombie", "minecraft:skeleton_skull", false),
                ] {
                    w.player = Some(wearing(head));
                    let mut m = mob(1, looking);
                    assert_eq!(
                        m.can_see_player_through_walls(&w, 16.0),
                        !hidden,
                        "{looking} looking at {head}"
                    );
                }
            }),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod target_change_hook_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use crate::mobs::{MobHooks, PlayerView, TargetChange};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Cancel(AtomicUsize);
    impl MobHooks for Cancel {
        fn enderman_anger_suppressed(&self, _: u32, _: &PlayerView) -> bool {
            false
        }
        fn can_grief(&self, _: u32, rule: bool) -> bool {
            rule
        }
        fn grief_hooked(&self) -> bool {
            false
        }
        fn living_visibility(&self, _: &PlayerView, _: u32, v: f64) -> f64 {
            v
        }
        fn living_change_target(
            &self,
            _: &mut Mob,
            _: &MobWorld<'_>,
            brain: bool,
            target: Option<Who>,
        ) -> TargetChange {
            assert!(!brain);
            assert_eq!(target, Some(Who::Player));
            self.0.fetch_add(1, Ordering::Relaxed);
            TargetChange::Keep
        }
    }

    #[test]
    #[ignore = "daily"]
    fn nearest_target_goal_respects_cancellation() {
        assert!(
            with_test_world(&[], |world, types| {
                let hook = Cancel(AtomicUsize::new(0));
                let mut world = world.clone();
                world.player = Some(test_player(Vec3::new(1.5, 64.0, 0.5)));
                world.mob_hooks = Some(&hook);
                let kind = Arc::new(types.types["minecraft:zombie"].clone());
                let mut mob = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                let mut goal = NearestTarget::player(false);
                goal.found = Some(Who::Player);
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut level.level(),
                    events: &mut events,
                };
                goal.start(&mut mob, &mut cx);
                assert_eq!(mob.ai.target, None);
                assert_eq!(hook.0.load(Ordering::Relaxed), 1);
                mob.ai.target = Some(Who::Player);
                assert!(target_continue(
                    &mut goal.target_goal,
                    false,
                    &mut mob,
                    &mut cx
                ));
                assert_eq!(hook.0.load(Ordering::Relaxed), 2);
                assert_eq!(mob.ai.target, Some(Who::Player));
            }),
            "prepared entity resources are required"
        );
    }
}

#[cfg(test)]
mod breed_xp_tests;

#[cfg(test)]
#[path = "breed_partner_range_tests.rs"]
mod breed_partner_range_tests;

#[cfg(test)]
mod within_home_tests {
    use super::within_home;

    /// `Mob.isWithinHome`: `Vec3i.distSqr` in doubles against the radius
    /// squared as a Java `int`.
    #[test]
    fn within_home_matches_vanilla_at_the_edges() {
        assert!(within_home([10, 64, -5], 6, [12, 64, -2]));
        assert!(
            !within_home([10, 64, -5], 6, [16, 64, -5]),
            "the radius itself is out"
        );
        assert!(!within_home([i32::MIN, 0, 0], 6, [i32::MAX, 0, 0]));
        assert!(!within_home([i32::MIN; 3], i32::MAX, [i32::MAX; 3]));
        // 65 536² wraps to 0; 46 341² wraps negative.
        assert!(!within_home([0, 0, 0], 65_536, [0, 0, 0]));
        assert!(!within_home([0, 0, 0], 46_341, [0, 0, 0]));
        assert!(within_home([0, 0, 0], 46_340, [46_339, 0, 0]));
    }
}

#[cfg(test)]
mod melee_range_tests {
    use super::*;

    fn mob_holding(item: &str, components: Option<&str>) -> Mob {
        let kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
        let mut stack = crate::items::ItemStack::new(item, 1);
        if let Some(text) = components {
            let tag = horizon_core::nbt::parse_snbt(text).unwrap().0;
            (stack.damage, stack.extra) = crate::item_data::decode_components(Some(&tag));
        }
        m.extra.set_main_hand_stack(Some(stack));
        m
    }
    /// A one-block target whose near face is `gap` blocks east of the mob's box.
    fn target(m: &Mob, gap: f64) -> Aabb {
        let x = m.bounds().max_position().x + gap;
        Aabb::new(Vec3::new(x, 64.0, 0.0), Vec3::new(x + 1.0, 65.0, 1.0))
    }

    /// `Mob.isWithinMeleeAttackRange` with `getActiveItem().get(ATTACK_RANGE)`:
    /// no component reaches sqrt(2.04) - 0.6 (about 0.83); a spear 4.5 and 2.0
    /// times its mob factor 0.5; a patched component with the codec's
    /// defaults (`mob_factor` 1, `min_reach` 0); a removed one the default.
    #[test]
    fn the_active_items_attack_range_sets_the_reach() {
        let sword = mob_holding("minecraft:iron_sword", None);
        assert!(sword.melee_reaches_beside(None, target(&sword, 0.8)));
        assert!(!sword.melee_reaches_beside(None, target(&sword, 0.9)));

        let spear = mob_holding("minecraft:iron_spear", None);
        assert!(spear.melee_reaches_beside(None, target(&spear, 2.2)));
        assert!(!spear.melee_reaches_beside(None, target(&spear, 2.3)));
        assert!(
            !spear.melee_reaches_beside(None, target(&spear, 0.5)),
            "inside the minimum range"
        );
        assert!(spear.melee_reaches_beside(None, target(&spear, 1.1)));

        let long = mob_holding(
            "minecraft:iron_sword",
            Some(r#"{"minecraft:attack_range":{max_reach:6.0f}}"#),
        );
        assert!(long.melee_reaches_beside(None, target(&long, 5.9)));
        assert!(
            long.melee_reaches_beside(None, target(&long, 0.0)),
            "no minimum by default"
        );
        assert!(!long.melee_reaches_beside(None, target(&long, 6.1)));

        let blunt = mob_holding(
            "minecraft:iron_spear",
            Some(r#"{"!minecraft:attack_range":{}}"#),
        );
        assert!(blunt.melee_reaches_beside(None, target(&blunt, 0.5)));
        assert!(!blunt.melee_reaches_beside(None, target(&blunt, 2.0)));
    }

    /// `Mob.getAttackBoundingBox`: a rider's box widened on x and z to its
    /// vehicle's (a 1.4 wide horse under a 0.6 wide zombie) before the reach
    /// is added; `LivingEntity.getHitbox`: a rider is hit from its seat up.
    #[test]
    fn a_riders_attack_box_takes_its_vehicles_width() {
        let mut rider = mob_holding("minecraft:iron_sword", None);
        let at = rider.position;
        let horse = Aabb::new(
            Vec3::new(at.x - 0.7, at.y - 1.0, at.z - 0.7),
            Vec3::new(at.x + 0.7, at.y + 0.6, at.z + 0.7),
        );
        // Its near face 0.9 past the zombie's box: past the default reach of
        // the zombie alone (about 0.83), within it from the horse's side.
        let target = target(&rider, 0.9);
        assert!(!rider.melee_reaches_beside(None, target));
        rider.extra.mount = Some(9);
        rider.seated(9, 0.7, horse);
        assert!(rider.melee_reaches_beside(Some(horse), target));
        // Its own box keeps its height: the horse's lower box adds nothing.
        let below = Aabb::new(
            Vec3::new(at.x + 0.9, at.y - 1.0, at.z),
            Vec3::new(at.x + 1.1, at.y - 0.5, at.z + 1.0),
        );
        assert!(!rider.melee_reaches_beside(Some(horse), below));

        assert_eq!(rider.hitbox().min_position().y, at.y + 0.7);
        // A seat left from another vehicle is not this one's.
        rider.extra.mount = Some(10);
        assert_eq!(rider.hitbox().min_position().y, at.y);
        rider.extra.mount = None;
        assert_eq!(rider.hitbox().min_position().y, at.y);
    }
}

#[cfg(test)]
mod melee_continue_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};

    /// Tick one `<MeleeAttack>` goal through the real selector.
    fn tick(goals: &mut GoalSelector, m: &mut Mob, world: &MobWorld) {
        let mut fixture = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w: world,
            level: &mut fixture.level(),
            events: &mut events,
        };
        goals.tick(m, &mut cx);
    }

    /// `MeleeAttackGoal.canContinueToUse`'s follow branch refuses a target
    /// outside the mob's home (`isWithinHome(target.blockPosition())`).
    #[test]
    #[ignore = "daily"]
    fn a_chase_stops_outside_the_mobs_home() {
        let mut outcomes = None;
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:iron_golem"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.ai.home = Some(([0, 64, 0], 8));
            m.ai.target = Some(Who::Player);
            let mut world = w.clone();
            world.player = Some(test_player(Vec3::new(0.5, 64.0, 0.5)));
            let mut goals = GoalSelector::default();
            goals.add(1, MeleeAttack::new(1.0, true));
            tick(&mut goals, &mut m, &world);
            let started = goals.is_running("MeleeAttack");
            world.player.as_mut().unwrap().position = Vec3::new(100.5, 64.0, 0.5);
            tick(&mut goals, &mut m, &world);
            outcomes = Some((started, goals.is_running("MeleeAttack")));
        });
        if !ran {
            return;
        }
        assert_eq!(
            outcomes,
            Some((true, false)),
            "the chase starts at home and stops when the target leaves its radius"
        );
    }

    /// The same branch refuses a spectator (`!(player.isSpectator() || player.isCreative())`).
    #[test]
    #[ignore = "daily"]
    fn a_chase_stops_when_the_target_is_a_spectator() {
        let mut outcomes = None;
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:iron_golem"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.ai.target = Some(Who::Player);
            let mut world = w.clone();
            world.player = Some(test_player(Vec3::new(0.5, 64.0, 0.5)));
            let mut goals = GoalSelector::default();
            goals.add(1, MeleeAttack::new(1.0, true));
            tick(&mut goals, &mut m, &world);
            let started = goals.is_running("MeleeAttack");
            world.player.as_mut().unwrap().spectator = true;
            tick(&mut goals, &mut m, &world);
            outcomes = Some((started, goals.is_running("MeleeAttack")));
        });
        if !ran {
            return;
        }
        assert_eq!(
            outcomes,
            Some((true, false)),
            "a mob chases a survival player and stops when they become a spectator"
        );
    }
}

#[cfg(test)]
mod breath_air_tests {
    use super::BreathAir;

    #[test]
    fn searches_neighbor_columns_in_vanilla_order() {
        let origin = [10, 20, 30];
        let air = [[10, 27, 29], [11, 21, 30], [10, 22, 31], [9, 23, 30]];
        assert_eq!(
            BreathAir::air_position(origin, |p| air.contains(&p)),
            Some([10, 27, 29])
        );
        assert_eq!(
            BreathAir::air_position(origin, |p| p == [10, 28, 30] || air.contains(&p)),
            Some([10, 28, 30])
        );
        for p in air {
            assert_eq!(BreathAir::air_position(origin, |q| q == p), Some(p));
        }
        // One block above the 9-block columns: not searched.
        assert_eq!(BreathAir::air_position(origin, |p| p == [10, 29, 30]), None);
    }
}

#[cfg(test)]
mod hurt_by_anger_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};

    /// `HurtByTargetGoal.canUse` refuses a player when the `universal_anger`
    /// game rule is on: the anger target goals handle that hit instead.
    #[test]
    #[ignore = "daily"]
    fn universal_anger_leaves_the_players_hit_to_the_anger_goals() {
        let mut outcomes = None;
        if !with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:cow"].clone());
            let mut truth = Vec::new();
            for rule in [false, true] {
                let mut world = w.clone();
                world.player = Some(test_player(Vec3::new(2.5, 64.0, 0.5)));
                world.universal_anger = rule;
                let mut m = Mob::new(1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.ai.last_hurt_by = Some(Who::Player);
                m.ai.last_hurt_by_time = 1;
                m.ai.goals.add(1, HurtByTarget::new());
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(&mut m, &mut cx);
                truth.push(goals.is_running("HurtByTarget"));
                m.ai.goals = goals;
            }
            outcomes = Some(truth);
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            Some(vec![true, false]),
            "a hit is retaliated with the rule off and left to the anger goals with it on"
        );
    }
}

impl Mob {
    /// `Mob.isWithinHome(BlockPos.containing(at))`; true with no home.
    pub(super) fn within_home_at(&self, at: horizon_core::geometry::Vec3) -> bool {
        let block = at.components().map(jmath::floor_i32);
        self.ai
            .home
            .is_none_or(|(center, radius)| within_home(center, radius, block))
    }
}

#[cfg(test)]
mod breed_continue_tests {
    use super::*;
    use crate::mobs::world::with_test_world;

    /// `BreedGoal.canContinueToUse` refuses a partner that is panicking. The
    /// goal starts with a calm partner and must stop when the partner panics.
    #[test]
    #[ignore = "daily"]
    fn a_breed_goal_stops_when_the_partner_panics() {
        let mut kind = None;
        if !with_test_world(&[], |_, types| {
            kind = Some(Arc::new(types.types["minecraft:cow"].clone()));
        }) {
            return;
        }
        let Some(kind) = kind else { return };
        let mut partner = Mob::new(2, kind.clone(), Vec3::new(2.5, 64.0, 0.5), 0.0);
        partner.extra.in_love = 600;
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.extra.in_love = 600;
        m.ai.goals.add(1, Breed::new(1.0));
        let mut started = None;
        let calm = [partner.seen(None, &crate::items::Items::empty())];
        if !with_test_world(&calm, |w, _| {
            let mut damage = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut damage.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            started = Some(goals.is_running("Breed"));
            m.ai.goals = goals;
        }) {
            return;
        }
        partner.ai.panicking = true;
        let panicking = [partner.seen(None, &crate::items::Items::empty())];
        let mut stopped = None;
        if !with_test_world(&panicking, |w, _| {
            let mut damage = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut damage.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            stopped = Some(!goals.is_running("Breed"));
            m.ai.goals = goals;
        }) {
            return;
        }
        assert_eq!(
            (started, stopped),
            (Some(true), Some(true)),
            "the breed goal starts for a calm partner and stops when it panics"
        );
    }

    /// `HoglinAi.wasHurtBy` / `setAttackTarget` erase `BREED_TARGET`: a
    /// running hoglin breed walk cannot continue at the erasure even though
    /// the hoglin (and its partner) stay in love. (The goal runner may start
    /// the walk again once the hoglin is idle again, as `AnimalMakeLove`
    /// does in vanilla; what the erasure guarantees is the stop.)
    #[test]
    #[ignore = "daily"]
    fn a_hoglin_breed_goal_stops_when_its_breed_target_is_erased() {
        let mut kind = None;
        if !with_test_world(&[], |_, types| {
            kind = Some(Arc::new(types.types["minecraft:hoglin"].clone()));
        }) {
            return;
        }
        let Some(kind) = kind else { return };
        let mut partner = Mob::new(2, kind.clone(), Vec3::new(2.5, 64.0, 0.5), 0.0);
        partner.extra.in_love = 600;
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.extra.in_love = 600;
        let seen = [partner.seen(None, &crate::items::Items::empty())];
        let mut continued = None;
        if !with_test_world(&seen, |w, _| {
            let mut damage = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut damage.level(),
                events: &mut events,
            };
            let mut goal = Breed {
                speed: 1.0,
                partner: Some(2),
                love_time: 0,
            };
            goal.start(&mut m, &mut cx);
            let walking = goal.can_continue(&mut m, &mut cx);
            crate::mobs::piglin::forget_breed_target(&mut m);
            let erased = goal.can_continue(&mut m, &mut cx);
            goal.stop(&mut m, &mut cx);
            continued = Some((walking, erased));
        }) {
            return;
        }
        assert_eq!(
            continued,
            Some((true, false)),
            "the walk continues while its breed target stands and stops at the erasure"
        );
        assert_eq!(m.extra.in_love, 600, "the love timer survives the erasure");
        assert_eq!(m.extra.piglin.breed_target, None);
    }
}

#[cfg(test)]
mod random_pos_tests {
    use super::*;
    use horizon_core::random::{EntityRandom, LegacyRandom};

    /// A grass shelf: grass at y63 over the chunks around the origin, air
    /// above and below, so the only standable cells near the origin are the
    /// grass tops at y64.
    fn grass_shelf(
        world: &mut crate::world::World,
        registry: &horizon_world::registry::BlockRegistry,
    ) {
        for (cx, cz) in [
            (-1, -1),
            (-1, 0),
            (-1, 1),
            (0, -1),
            (0, 0),
            (0, 1),
            (1, -1),
            (1, 0),
            (1, 1),
        ] {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
        let grass = registry.default_state("minecraft:grass_block").unwrap();
        for x in -16..16 {
            for z in -16..16 {
                world.set(x, 63, z, grass).unwrap();
            }
        }
    }

    /// `LandRandomPos.getPos` on grass: the first valid attempt scores the
    /// animal ceiling (10.0 on grass), yet all ten attempts still draw
    /// their three direction ints — the spot and the RNG stream after it
    /// are vanilla's.
    #[test]
    #[ignore = "daily"]
    fn land_stroll_on_grass_draws_all_ten_attempts() {
        use crate::mobs::world::with_built_test_world;
        let mut found = 0;
        let mut ran = false;
        with_built_test_world(&[], grass_shelf, |w, types| {
            ran = true;
            let kind = Arc::new(types.types["minecraft:cow"].clone());
            for seed in 0..40_i64 {
                let mut m = Mob::with_random(
                    1,
                    kind.clone(),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                    EntityRandom::own(LegacyRandom::new(seed)),
                );
                // LandRandomPos's ten attempts (2h+1 = 21, 2v+1 = 15); a
                // homeless cow's `toward` draws nothing.
                let mut expected = m.random.clone();
                for _ in 0..10 {
                    let _ = expected.next_int_bound(21);
                    let _ = expected.next_int_bound(15);
                    let _ = expected.next_int_bound(21);
                }
                let pos = m.land_random_pos(w, 10, 7);
                let probe = |r: &mut LegacyRandom| {
                    (0..4)
                        .map(|_| r.next_int_bound(1 << 20).unwrap_or(0))
                        .collect::<Vec<_>>()
                };
                let draws = (probe(&mut m.random), probe(&mut expected));
                assert_eq!(
                    draws.0, draws.1,
                    "seed {seed}: the stroll must draw what vanilla's ten attempts draw"
                );
                if let Some(p) = pos {
                    found += 1;
                    assert_eq!(p[1], 64.0, "seed {seed}: a grass-top spot");
                    assert_eq!(
                        w.block_name(p[0].floor() as i32, 63, p[2].floor() as i32),
                        "minecraft:grass_block",
                        "seed {seed}: over grass"
                    );
                }
            }
        });
        assert!(ran, "vanilla data is missing");
        assert!(found > 0, "some seed must stroll onto the grass");
    }
}
