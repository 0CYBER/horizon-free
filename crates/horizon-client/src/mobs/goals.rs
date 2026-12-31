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

mod animal;
#[path = "animal_panic.rs"]
mod animal_panic;
mod brain_look;
mod combat;
mod environment;
mod random_pos;
#[path = "goals/stroll.rs"]
mod stroll;
mod targeting;

pub use animal::{Avoid, AvoidEntity, Breed, FollowMob, FollowParent, Tempt};
pub(crate) use animal_panic::animal_water_pos;
pub use animal_panic::{AnimalPanic, water_pos};
pub use brain_look::BrainLookAround;
pub use combat::{LeapAtTarget, MeleeAttack, MeleeTiming};
pub use environment::{
    BreathAir, EatBlock, FleeSun, MoveToBlock, RestrictSun, TryFindWater, hide_pos,
};
pub use stroll::Stroll;
pub use targeting::{
    HurtByTarget, NearestTarget, Prey, TargetState, refuses_attack_type, target_continue,
};

/// `Mob.isWithinHome(BlockPos)`: `Vec3i.distSqr` in doubles, so no
/// coordinate pair overflows, against the radius squared as a Java `int`
/// (which wraps past 46 340, as vanilla's does).
pub fn within_home(c: [i32; 3], r: i32, p: [i32; 3]) -> bool {
    let d = |i: usize| f64::from(c[i]) - f64::from(p[i]);
    d(0) * d(0) + d(1) * d(1) + d(2) * d(2) < f64::from(r.wrapping_mul(r))
}

/// The block a mob stands in (`blockPosition`).
fn block_of(m: &Mob) -> [i32; 3] {
    m.position.components().map(jmath::floor_i32)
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

#[cfg(test)]
mod breeding_variant_tests;
#[cfg(test)]
mod eat_block_tests;
#[cfg(test)]
#[path = "melee_timing_tests.rs"]
mod melee_timing_tests;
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
mod avoid_entity_targeting_tests;
#[cfg(test)]
#[path = "breed_partner_range_tests.rs"]
mod breed_partner_range_tests;
#[cfg(test)]
mod breed_xp_tests;
#[cfg(test)]
mod hurt_by_ally_tests;
#[cfg(test)]
mod move_to_block_tests;
#[cfg(test)]
#[path = "panic_tests.rs"]
mod panic_tests;
#[cfg(test)]
mod peaceful_targets_tests;
#[cfg(test)]
mod remove_all_tests;
#[cfg(test)]
mod target_change_hook_tests;
#[cfg(test)]
mod visibility_hook_tests;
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
mod melee_continue_tests;
#[cfg(test)]
mod melee_range_tests;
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

#[cfg(test)]
mod breed_continue_tests;
#[cfg(test)]
mod random_pos_tests;
