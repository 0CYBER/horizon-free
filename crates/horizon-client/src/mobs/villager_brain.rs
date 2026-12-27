//! The villager's `Brain` (`Villager.BRAIN_PROVIDER` and
//! `VillagerGoalPackages`), ported behaviour for behaviour: memories that
//! expire, the nine sensors and their scan rates, activities from the
//! `villager_activity` timeline, and the behaviours of each activity, started
//! and ticked in vanilla's order (priority, then the activity's slot in
//! `Brain.availableBehaviorsByPriority`'s hash map, then insertion order).
//!
//! The level random (`ServerLevel.getRandom`) times behaviours and POI scans;
//! the mob's own random drives positions, sounds and jumps. `RunOne` and the
//! other `GateBehavior`s shuffle with a random of their own, seeded with
//! `Brain::shuffle_seed` when the brain is built.
mod reputation;
mod restock;
pub use reputation::murder_witnesses;
use reputation::targetable;

use super::{
    Mob, MobEvent, MobWorld, Species, Who,
    brain::Timed,
    path::{Path, PathNode},
};
use crate::entities::ItemEntity;
use crate::health::DamageLevel;
use horizon_core::{
    geometry::Vec3,
    random::{LegacyRandom, LevelRandom, RandomSource},
};
pub(super) use restock::restock_if_due;

/// `MemorySlot.NEVER_EXPIRE`.
pub(super) const NEVER: i64 = i64::MAX;

/// `MemorySlot`: a value and its time to live.
#[derive(Clone, Debug)]
pub struct Slot<T> {
    v: Option<T>,
    pub(super) ttl: i64,
}
impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            v: None,
            ttl: NEVER,
        }
    }
}
impl<T> Slot<T> {
    /// `MemorySlot.tick` (`Brain.forgetOutdatedMemories`).
    pub(super) fn tick(&mut self) {
        self.tick_by(1);
    }
    /// Advance this memory's TTL by `delta` elapsed ticks (`delta >= 1`).
    /// Equivalent to calling [`Self::tick`] `delta` times.
    pub(super) fn tick_by(&mut self, delta: i64) {
        if self.v.is_some() && self.ttl != NEVER {
            if self.ttl < delta {
                self.clear();
            } else {
                self.ttl -= delta;
            }
        }
    }
    pub fn set(&mut self, v: T) {
        self.v = Some(v);
        self.ttl = NEVER;
    }
    pub fn set_ttl(&mut self, v: T, ttl: i64) {
        self.v = Some(v);
        self.ttl = ttl;
    }
    pub fn set_opt(&mut self, v: Option<T>) {
        match v {
            Some(v) => self.set(v),
            None => self.clear(),
        }
    }
    pub fn clear(&mut self) {
        self.v = None;
        self.ttl = NEVER;
    }
    /// Takes the value out (the slot reads absent until it is set again):
    /// lets a sensor refill the same allocation instead of cloning it.
    fn take(&mut self) -> Option<T> {
        self.ttl = NEVER;
        self.v.take()
    }
    pub fn get(&self) -> Option<&T> {
        self.v.as_ref()
    }
    pub fn get_mut(&mut self) -> Option<&mut T> {
        self.v.as_mut()
    }
    pub fn present(&self) -> bool {
        self.v.is_some()
    }
    /// The time to live (`i64::MAX`: never expires).
    pub fn ttl(&self) -> i64 {
        self.ttl
    }
}
impl<T: Clone> Slot<T> {
    pub fn value(&self) -> Option<T> {
        self.v.clone()
    }
}
impl<T> Slot<Vec<T>> {
    /// `Brain.setMemory` of a collection: an empty one erases the memory.
    pub(super) fn set_list(&mut self, v: Vec<T>) {
        if v.is_empty() {
            self.clear();
        } else {
            self.set(v);
        }
    }
}

/// `PositionTracker`: an entity (`EntityTracker`, at its eyes or feet) or a
/// block (`BlockPosTracker`, at its centre or at a given point).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tracker {
    Entity(Who, bool),
    Block([i32; 3]),
    Point([f64; 3]),
}
impl Tracker {
    /// `currentPosition`.
    pub fn position(&self, w: &MobWorld) -> Option<[f64; 3]> {
        match *self {
            Tracker::Entity(who, eye) => w.target_info(who).map(|t| {
                [
                    t.position.x,
                    if eye { t.eye_y } else { t.position.y },
                    t.position.z,
                ]
            }),
            Tracker::Block(p) => Some([
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + 0.5,
                f64::from(p[2]) + 0.5,
            ]),
            Tracker::Point(v) => Some(v),
        }
    }
    /// `currentBlockPosition`.
    pub fn block(&self, w: &MobWorld) -> Option<[i32; 3]> {
        match *self {
            Tracker::Entity(who, _) => w.target_info(who).map(|t| block_of(t.position)),
            Tracker::Block(p) => Some(p),
            Tracker::Point(v) => Some([
                v[0].floor() as i32,
                v[1].floor() as i32,
                v[2].floor() as i32,
            ]),
        }
    }
}
fn block_of(p: Vec3) -> [i32; 3] {
    super::brain::block_of(p)
}
/// `WalkTarget`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WalkTarget {
    pub target: Tracker,
    pub speed: f32,
    pub close: i32,
}
impl WalkTarget {
    pub(super) fn block(p: [i32; 3], speed: f32, close: i32) -> Self {
        Self {
            target: Tracker::Block(p),
            speed,
            close,
        }
    }
    /// `new WalkTarget(Vec3, ...)`: the block containing the point.
    pub(super) fn point(p: [f64; 3], speed: f32, close: i32) -> Self {
        Self::block(
            [
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            ],
            speed,
            close,
        )
    }
}

/// `NearestVisibleLivingEntities`: the nearby entities and a lazily filled
/// cache of `Sensor.isEntityTargetable`.
#[derive(Clone, Debug, Default)]
pub struct Visible {
    pub(super) list: Vec<Who>,
    pub(super) cache: Vec<(Who, bool)>,
}

/// The memories a villager's brain registers.
#[derive(Clone, Debug, Default)]
pub struct Memories {
    pub home: Slot<[i32; 3]>,
    pub job_site: Slot<[i32; 3]>,
    pub potential_job_site: Slot<[i32; 3]>,
    pub meeting_point: Slot<[i32; 3]>,
    pub secondary_job_site: Slot<Vec<[i32; 3]>>,
    pub mobs: Slot<Vec<Who>>,
    pub visible_mobs: Slot<Visible>,
    pub visible_villager_babies: Slot<Vec<Who>>,
    pub nearest_players: Slot<Vec<Who>>,
    pub nearest_visible_player: Slot<Who>,
    pub nearest_visible_targetable_player: Slot<Who>,
    pub nearest_visible_targetable_players: Slot<Vec<Who>>,
    pub walk_target: Slot<WalkTarget>,
    pub look_target: Slot<Tracker>,
    pub interaction_target: Slot<Who>,
    pub breed_target: Slot<Who>,
    /// `PATH`: the navigation's path (its target).
    pub path: Slot<Path>,
    pub doors_to_close: Slot<Vec<[i32; 3]>>,
    pub nearest_bed: Slot<[i32; 3]>,
    /// `HURT_BY`: the damage (its game time).
    pub hurt_by: Slot<i64>,
    pub hurt_by_entity: Slot<Who>,
    pub nearest_hostile: Slot<Who>,
    pub hiding_place: Slot<[i32; 3]>,
    pub heard_bell_time: Slot<i64>,
    /// `NEAREST_VISIBLE_WANTED_ITEM`: where the item entity lies.
    pub nearest_wanted_item: Slot<[f64; 3]>,
    pub cant_reach_walk_target_since: Slot<i64>,
    pub golem_detected_recently: Slot<bool>,
    pub last_slept: Slot<i64>,
    pub last_woken: Slot<i64>,
    pub last_worked_at_poi: Slot<i64>,
}
impl Memories {
    pub fn tick(&mut self) {
        self.tick_by(1);
    }
    fn tick_by(&mut self, delta: i64) {
        self.tick_memories(delta, delta);
    }
    fn tick_memories(&mut self, delta: i64, golem_delta: i64) {
        self.home.tick_by(delta);
        self.job_site.tick_by(delta);
        self.potential_job_site.tick_by(delta);
        self.meeting_point.tick_by(delta);
        self.secondary_job_site.tick_by(delta);
        self.mobs.tick_by(delta);
        self.visible_mobs.tick_by(delta);
        self.visible_villager_babies.tick_by(delta);
        self.nearest_players.tick_by(delta);
        self.nearest_visible_player.tick_by(delta);
        self.nearest_visible_targetable_player.tick_by(delta);
        self.nearest_visible_targetable_players.tick_by(delta);
        self.walk_target.tick_by(delta);
        self.look_target.tick_by(delta);
        self.interaction_target.tick_by(delta);
        self.breed_target.tick_by(delta);
        self.path.tick_by(delta);
        self.doors_to_close.tick_by(delta);
        self.nearest_bed.tick_by(delta);
        self.hurt_by.tick_by(delta);
        self.hurt_by_entity.tick_by(delta);
        self.nearest_hostile.tick_by(delta);
        self.hiding_place.tick_by(delta);
        self.heard_bell_time.tick_by(delta);
        self.nearest_wanted_item.tick_by(delta);
        self.cant_reach_walk_target_since.tick_by(delta);
        self.golem_detected_recently.tick_by(golem_delta);
        self.last_slept.tick_by(delta);
        self.last_woken.tick_by(delta);
        self.last_worked_at_poi.tick_by(delta);
    }
    /// `Brain.pack`: the memories with a codec, which a rebuilt brain keeps.
    fn pack(&self) -> Memories {
        Memories {
            home: self.home.clone(),
            job_site: self.job_site.clone(),
            potential_job_site: self.potential_job_site.clone(),
            meeting_point: self.meeting_point.clone(),
            golem_detected_recently: self.golem_detected_recently.clone(),
            last_slept: self.last_slept.clone(),
            last_woken: self.last_woken.clone(),
            last_worked_at_poi: self.last_worked_at_poi.clone(),
            ..Memories::default()
        }
    }
}

/// `Activity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Core,
    Idle,
    Work,
    Play,
    Rest,
    Meet,
    Panic,
    Raid,
    PreRaid,
    Hide,
}
impl Act {
    pub fn name(self) -> &'static str {
        match self {
            Act::Core => "core",
            Act::Idle => "idle",
            Act::Work => "work",
            Act::Play => "play",
            Act::Rest => "rest",
            Act::Meet => "meet",
            Act::Panic => "panic",
            Act::Raid => "raid",
            Act::PreRaid => "pre_raid",
            Act::Hide => "hide",
        }
    }
    /// The bucket order of `HashMap<Activity, ...>` (16 buckets, the hash
    /// of the name; equal buckets keep the villager's insertion order).
    fn slot(self) -> u8 {
        match self {
            Act::Play => 0,
            Act::Core => 1,
            Act::Rest => 2,
            Act::Hide => 3,
            Act::Meet => 4,
            Act::Idle => 5,
            Act::PreRaid => 6,
            Act::Work => 7,
            Act::Panic => 8,
            Act::Raid => 9,
        }
    }
}

/// The scan rate of each sensor, in `BRAIN_PROVIDER` order.
const SENSOR_RATES: [i64; 9] = [20, 20, 20, 20, 20, 20, 20, 40, 200];

/// A villager's brain.
#[derive(Clone, Debug)]
pub struct Brain {
    pub mem: Memories,
    sensors: [i64; 9],
    /// The active non-core activity (`CORE` is always active).
    pub activity: Act,
    default_activity: Act,
    last_schedule_update: i64,
    list: Vec<Entry>,
    /// The activity of each behaviour in `list` and whether it runs, side by side: a tick asks
    /// every behaviour for both, and a hall's villagers keep far more of them than fit in the
    /// caches near the core.
    marks: Marks,
    pub shuffle_seed: i64,
    baby: bool,
    /// Whether the nearest-bed sensor's batch cache is used (`NearestBedSensor`).
    bed_cache: Vec<([i32; 3], i64)>,
    /// `NearestItemSensor` is due; the game, which knows the items, answers.
    scan_items: bool,
    /// `game_time` of the last `Brain.tick`; used to advance memory TTLs and
    /// sensor timers by real elapsed ticks when DAB skips brain ticks.
    last_tick: Option<i64>,
    /// `game_time` when `golem_detected` wrote `golem_detected_recently` outside a brain tick;
    /// cleared on the next `Brain.tick` so the memory only ages for ticks elapsed since that write.
    golem_detected_at: Option<i64>,
    /// Next 100-tick `GolemCheck` timestamp for `B::PanicTrigger` (`i64::MIN` until initialized).
    panic_next_check: i64,
}
#[derive(Clone, Debug)]
struct Entry {
    prio: i32,
    act: Act,
    b: B,
}
/// [`Brain::marks`]. A copied brain starts without them, as a copied mod behaviour stops running:
/// its next tick makes them again.
#[derive(Debug, Default)]
struct Marks(Vec<(Act, bool)>);
impl Clone for Marks {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl Marks {
    fn set(&mut self, list: &[Entry]) {
        self.0.clear();
        self.0.extend(list.iter().map(Entry::mark));
    }
}
impl Entry {
    /// Its activity and whether it runs, as [`Brain::marks`] keeps them.
    fn mark(&self) -> (Act, bool) {
        (self.act, self.b.running())
    }
}

fn brain(m: &Mob) -> Option<&Brain> {
    super::villager::ext(m).and_then(|e| e.brain.as_deref())
}
fn brain_mut(m: &mut Mob) -> &mut Brain {
    if brain(m).is_none() {
        let (baby, farmer) = (m.is_baby(), super::villager::is_farmer(m));
        let id = m.kind.id.clone();
        super::villager::ext_mut(m).brain = Some(Box::new(Brain::new(&id, baby, 0, farmer)));
    }
    super::villager::ext_mut(m).brain.as_deref_mut().unwrap()
}
pub(super) fn mem(m: &mut Mob) -> &mut Memories {
    &mut brain_mut(m).mem
}
/// `CANT_REACH_WALK_TARGET_SINCE`, for `compute_path`.
fn cant_reach(m: &mut Mob) -> &mut Slot<i64> {
    &mut mem(m).cant_reach_walk_target_since
}
pub(super) fn mem_ref(m: &Mob) -> Option<&Memories> {
    brain(m).map(|b| &b.mem)
}

impl Brain {
    fn new(mob_id: &str, baby: bool, shuffle_seed: i64, farmer: bool) -> Self {
        let mut b = Brain {
            mem: Memories::default(),
            sensors: [0; 9],
            activity: Act::Idle,
            default_activity: Act::Idle,
            last_schedule_update: -9999,
            list: packages(baby, shuffle_seed, farmer),
            marks: Marks::default(),
            shuffle_seed,
            baby,
            bed_cache: Vec::new(),
            scan_items: false,
            last_tick: None,
            golem_detected_at: None,
            panic_next_check: i64::MIN,
        };
        // The parts' behaviors join before the sort, so each lands after
        // vanilla's of its priority and activity (arismoko/horizon#824). Nothing joins a
        // type no part attached to, and nothing is asked or built then.
        let before = b.list.len();
        attach_behaviors(mob_id, &mut b.list);
        if b.list.len() > before {
            b.list.sort_by_key(|e| (e.prio, e.act.slot()));
        }
        b
    }
    fn requirements_met(&self, a: Act) -> bool {
        match a {
            Act::Work => !self.baby && self.mem.job_site.present(),
            Act::Play => self.baby,
            Act::Meet => self.mem.meeting_point.present(),
            Act::Core
            | Act::Idle
            | Act::Rest
            | Act::Panic
            | Act::Raid
            | Act::PreRaid
            | Act::Hide => true,
        }
    }
    pub fn is_active(&self, a: Act) -> bool {
        a == Act::Core || a == self.activity
    }
    /// `setActiveActivityIfPossible`.
    pub fn set_active_if_possible(&mut self, a: Act) {
        if self.requirements_met(a) {
            self.activity = a;
        } else {
            self.activity = self.default_activity;
        }
    }
    /// `updateActivityFromSchedule`.
    fn update_from_schedule(&mut self, game_time: i64, day_time: i64) {
        if game_time - self.last_schedule_update > 20 {
            self.last_schedule_update = game_time;
            let scheduled = schedule(self.baby, day_time);
            if !self.is_active(scheduled) {
                self.set_active_if_possible(scheduled);
            }
        }
    }
}
/// The `villager_activity` and `baby_villager_activity` timelines.
fn schedule(baby: bool, day_time: i64) -> Act {
    match super::villager::activity_at(baby, day_time) {
        super::villager::Activity::Idle => Act::Idle,
        super::villager::Activity::Work => Act::Work,
        super::villager::Activity::Play => Act::Play,
        super::villager::Activity::Meet => Act::Meet,
        super::villager::Activity::Rest => Act::Rest,
    }
}

/// `Brain.Provider.makeBrain` and `Villager.registerBrainGoals`: a new brain
/// from the packed memories (the sensors' first scans are delayed by draws
/// from the mob's random), on the timeline's activity.
fn make_brain(m: &mut Mob, packed: Memories, shuffle_seed: i64, w_times: (i64, i64)) -> Brain {
    let mut b = Brain::new(
        &m.kind.id,
        m.is_baby(),
        shuffle_seed,
        super::villager::is_farmer(m),
    );
    for (i, rate) in SENSOR_RATES.iter().enumerate() {
        b.sensors[i] = i64::from(m.random.next_int_bound(*rate as i32).unwrap_or(0));
    }
    b.mem = packed;
    b.update_from_schedule(w_times.0, w_times.1);
    b
}

/// Builds the villager's brain as its constructor does, at this game time:
/// the memories it remembers (job site, bed, bell) come from the mob.
pub fn init(m: &mut Mob, game_time: i64, day_time: i64, shuffle_seed: i64) {
    let saved = super::villager::ext_mut(m).saved_memories.take();
    let mut packed = saved.as_deref().cloned().unwrap_or_default();
    if saved.is_none() {
        packed.job_site.set_opt(m.extra.home);
        packed.home.set_opt(m.extra.bed);
        packed.meeting_point.set_opt(m.extra.meeting);
        if let Some(t) = super::villager::ext(m).and_then(|e| e.last_slept) {
            packed.last_slept.set(t);
        }
    }
    let b = make_brain(m, packed, shuffle_seed, (game_time, day_time));
    super::villager::ext_mut(m).brain = Some(Box::new(b));
}

/// What behaviours read and emit during a brain tick.
pub struct Bx<'a, 'w, 'l> {
    pub w: &'a MobWorld<'w>,
    pub level: &'a mut DamageLevel<'l>,
    pub events: &'a mut Vec<MobEvent>,
    pub now: i64,
    /// Real elapsed game ticks since the previous brain tick (`1` without DAB).
    pub delta: i64,
    /// `Villager.refreshBrain` was asked for.
    refresh: bool,
}

/// `Brain.tick` (from `Villager.customServerAiStep`).
pub fn tick(m: &mut Mob, w: &MobWorld, level: &mut DamageLevel<'_>, events: &mut Vec<MobEvent>) {
    if brain(m).is_none() {
        let seed = i64::from(m.id);
        init(m, w.game_time, w.day_time, seed);
    }
    let (delta, golem_delta) = {
        let b = brain_mut(m);
        let delta = b.last_tick.map_or(1, |prev| (w.game_time - prev).max(1));
        b.last_tick = Some(w.game_time);
        let golem_delta = b
            .golem_detected_at
            .take()
            .map_or(delta, |written_at| (w.game_time - written_at).max(1));
        (delta, golem_delta)
    };
    // forgetOutdatedMemories
    mem(m).tick_memories(delta, golem_delta);
    tick_sensors(m, w, level.random(), events, delta);
    let mut list = std::mem::take(&mut brain_mut(m).list);
    let mut marks = std::mem::take(&mut brain_mut(m).marks);
    if marks.0.len() != list.len() {
        marks.set(&list);
    }
    let mut cx = Bx {
        w,
        level,
        events,
        now: w.game_time,
        delta,
        refresh: false,
    };
    // The brain whose behaviours these are: after a refresh they keep running
    // against the new brain's memories, gated by the old brain's activities.
    let mut old_activity: Option<Act> = None;
    let mut refreshed = false;
    for i in 0..list.len() {
        let (act, running) = marks.0[i];
        debug_assert_eq!((act, running), list[i].mark());
        let active = match old_activity {
            Some(a) => act == Act::Core || act == a,
            None => brain_mut(m).is_active(act),
        };
        if active && !running {
            list[i].b.try_start(m, &mut cx);
            marks.0[i] = list[i].mark();
            if cx.refresh {
                cx.refresh = false;
                old_activity = Some(brain_mut(m).activity);
                refresh(m, &mut list, i, &mut cx);
                marks.set(&list);
                refreshed = true;
            }
        }
    }
    for (e, mark) in list.iter_mut().zip(&mut marks.0) {
        if mark.1 {
            e.b.tick_or_stop(m, &mut cx);
            *mark = e.mark();
        }
    }
    if !refreshed {
        let b = brain_mut(m);
        (b.list, b.marks) = (list, marks);
    }
    sync(m, w.game_time);
}

/// `Villager.ageBoundaryReached`: a villager that grew up gets a new brain
/// (the schedule it follows is the adult's), as `refreshBrain` builds it.
pub fn age_boundary_reached(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if brain(m).is_none() {
        return;
    }
    let mut list = std::mem::take(&mut brain_mut(m).list);
    let mut cx = Bx {
        w,
        level,
        events,
        now: w.game_time,
        delta: 1,
        refresh: false,
    };
    refresh(m, &mut list, usize::MAX, &mut cx);
}

/// `Villager.refreshBrain`: stop every running behaviour, then rebuild the
/// brain from the remembered memories.
fn refresh(m: &mut Mob, list: &mut [Entry], current: usize, cx: &mut Bx) {
    for (i, e) in list.iter_mut().enumerate() {
        if i != current && e.b.running() {
            e.b.do_stop(m, cx);
        }
    }
    let b = brain_mut(m);
    let packed = b.mem.pack();
    let seed = b.shuffle_seed;
    let last_tick = b.last_tick;
    let golem_detected_at = b.golem_detected_at;
    let mut nb = make_brain(m, packed, seed, (cx.w.game_time, cx.w.day_time));
    nb.last_tick = last_tick;
    nb.golem_detected_at = golem_detected_at;
    super::villager::ext_mut(m).brain = Some(Box::new(nb));
}

/// Mirrors the remembered positions onto the mob (saved, seen by others),
/// and the sleep and golem memories onto `villager::Ext`.
fn sync(m: &mut Mob, now: i64) {
    let (job, home, meeting, slept, golem, potential) = {
        let b = brain_mut(m);
        (
            b.mem.job_site.value(),
            b.mem.home.value(),
            b.mem.meeting_point.value(),
            b.mem.last_slept.value(),
            b.mem
                .golem_detected_recently
                .get()
                .map(|_| now + b.mem.golem_detected_recently.ttl + 1),
            b.mem.potential_job_site.value(),
        )
    };
    m.extra.home = job;
    m.extra.bed = home;
    m.extra.meeting = meeting;
    let e = super::villager::ext_mut(m);
    e.released_pois
        .retain(|p| [job, home, meeting, potential].contains(&Some(*p)));
    e.last_slept = slept;
    e.golem_until = golem.unwrap_or(0);
    // A memory cleared or expired this tick leaves no dimension behind for
    // the next one made here (in the overworld) to inherit. The slots are
    // in `memory_dimensions` order: home, job_site, meeting, potential.
    if job.is_none() {
        e.memory_dimensions[1] = None;
    }
    if home.is_none() {
        e.memory_dimensions[0] = None;
    }
    if meeting.is_none() {
        e.memory_dimensions[2] = None;
    }
    if potential.is_none() {
        e.memory_dimensions[3] = None;
    }
}

// ---- Sensors ------------------------------------------------------------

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
    if mobs_buf.is_empty() {
        mm.mobs.clear();
    } else {
        mm.mobs.set(mobs_buf);
    }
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
include!("villager_brain/hostile_sensor.rs");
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
#[path = "villager_secondary.rs"]
mod secondary;
use secondary::sense_secondary;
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

// ---- Behaviours ---------------------------------------------------------
use horizon_world::poi::{PoiIdentity as Poi, PoiType};

#[path = "villager_jobs.rs"]
mod profession_jobs;

pub use profession_jobs::poi_of_state;
use profession_jobs::*;
pub use profession_jobs::{apply_yield_job_site, poi_at};

/// A remembered position and an occupied POI are distinct. Removing a
/// record frees its tickets without erasing any villager's brain memories.
pub fn ticket_current(m: &Mob, pos: [i32; 3]) -> bool {
    super::villager::ext(m).is_none_or(|e| !e.released_pois.contains(&pos))
}

pub fn release_removed_pois(m: &mut Mob, removed: &std::collections::HashSet<[i32; 3]>) {
    if m.species() != Species::Villager {
        return;
    }
    for p in [
        m.extra.home,
        m.extra.bed,
        m.extra.meeting,
        potential_job_site(m),
    ]
    .into_iter()
    .flatten()
    {
        if removed.contains(&p) && ticket_current(m, p) {
            super::villager::ext_mut(m).released_pois.push(p);
        }
    }
}

/// Tickets taken on a POI: by this villager's memories and by others'
/// (the map from [`others_tickets`], or empty when the others were counted
/// only for the candidates at hand, as in [`pois_in_range`]).
fn tickets(m: &Mob, others: &crate::fast_hash::FxHashMap<[i32; 3], usize>, p: [i32; 3]) -> usize {
    let mut n = 0;
    if let Some(mm) = mem_ref(m) {
        for s in [
            &mm.job_site,
            &mm.potential_job_site,
            &mm.home,
            &mm.meeting_point,
        ] {
            if s.get() == Some(&p) && ticket_current(m, p) {
                n += 1;
            }
        }
    }
    n + others.get(&p).copied().unwrap_or(0)
}
/// The tickets the other living villagers' POIs take, by POI.
pub(super) fn others_tickets(
    m: &Mob,
    w: &MobWorld,
) -> crate::fast_hash::FxHashMap<[i32; 3], usize> {
    let mut taken = crate::fast_hash::FxHashMap::default();
    let mut count = |o: &super::Seen| {
        if o.id != m.id && o.alive && o.species == Species::Villager {
            for q in [o.job, o.bed, o.potential_job, o.meeting]
                .into_iter()
                .flatten()
            {
                *taken.entry(q).or_insert(0) += 1;
            }
        }
    };
    match w.others_villagers {
        Some(slots) => {
            slots.iter().for_each(|&i| count(&w.others[i as usize]));
        }
        None => w.others.iter().for_each(count),
    }
    taken
}
/// The tickets taken on each POI by the living villagers among `mobs`, by
/// position: every villager's job site, potential job site, home and meeting
/// point memories count one (`PoiRecord.acquireTicket`, as [`tickets`] reads
/// them). What a POI save subtracts from its type's max to write the record's
/// live `free_tickets`.
pub fn taken_poi_tickets(mobs: &[Mob]) -> std::collections::HashMap<[i32; 3], i32> {
    let mut taken = std::collections::HashMap::new();
    for m in mobs {
        if !m.alive() || m.species() != Species::Villager {
            continue;
        }
        // A villager whose brain was never built (NoAI) still holds its
        // tickets in the memories it was loaded with, as entity_nbt writes.
        let saved = super::villager::ext(m).and_then(|e| e.saved_memories.as_deref());
        let Some(mm) = mem_ref(m).or(saved) else {
            continue;
        };
        for p in [
            mm.job_site.value(),
            mm.potential_job_site.value(),
            mm.home.value(),
            mm.meeting_point.value(),
        ]
        .into_iter()
        .flatten()
        {
            if ticket_current(m, p) {
                *taken.entry(p).or_insert(0) += 1;
            }
        }
    }
    taken
}
/// The POIs of chunk `(qx, qz)` from `y0` to `y1` (within the world), in
/// scan order: y, then z, then x. Only the indexed POI blocks of the sections
/// are visited (`PoiManager.getInChunk`).
fn chunk_pois(
    w: &MobWorld,
    (qx, qz): (i32, i32),
    y0: i32,
    y1: i32,
    lists: &mut Vec<(i32, std::sync::Arc<[(u16, Poi)]>)>,
    mut visit: impl FnMut(Poi, [i32; 3]),
) {
    let Some(chunk) = w.world.chunks.get(&(qx, qz)) else {
        return;
    };
    let kind = |state: u32| poi_of_state(w, horizon_world::registry::BlockStateId(state));
    let min = w.world.bottom_y();
    lists.clear();
    w.world.pois.column(chunk, min, (y0, y1), kind, lists);
    for (base, pois) in lists.iter() {
        for &(i, poi) in pois.iter() {
            let i = i32::from(i);
            let y = base + (i >> 8);
            if (y0..=y1).contains(&y) {
                visit(poi, [qx * 16 + (i & 15), y, qz * 16 + (i >> 4 & 15)]);
            }
        }
    }
}
/// `PoiManager.getInRange` with `HAS_SPACE`, nearest first (`distSqr` to the
/// block, ties in scan order: chunk by chunk, z then x, and y, z, x within),
/// filtered by `accept`.
fn pois_in_range(
    m: &Mob,
    w: &MobWorld,
    f: PoiFilter,
    radius: i32,
    mut accept: impl FnMut([i32; 3]) -> bool,
) -> Vec<(Poi, [i32; 3])> {
    let c = block_of(m.position);
    let mut found = Vec::new();
    let mut lists = Vec::new();
    let r2 = i64::from(radius) * i64::from(radius);
    // Exactly the chunks holding a block within `radius` on x/z (a POI
    // further out fails the distance test anyway), in scan order.
    let y0 = (c[1] - radius).max(w.world.bottom_y());
    let y1 = (c[1] + radius).min(w.world.top_y() - 1);
    for qz in (c[2] - radius) >> 4..=(c[2] + radius) >> 4 {
        for qx in (c[0] - radius) >> 4..=(c[0] + radius) >> 4 {
            chunk_pois(w, (qx, qz), y0, y1, &mut lists, |poi, p| {
                if (p[0] - c[0]).abs() > radius
                    || (p[2] - c[2]).abs() > radius
                    || dist_sqr(p, c) > r2
                    || !poi_matches(m, f, poi, w.professions)
                {
                    return;
                }
                if accept(p) {
                    found.push((poi, p));
                }
            });
        }
    }
    if !found.is_empty() {
        // How taken each candidate is, counted once over the other living
        // villagers but only for the candidates themselves (binary search
        // over their sorted positions) instead of a ticket map over every
        // villager's memories. The only caller accepts every candidate, so
        // testing `accept` before the (pure) ticket count changes nothing.
        let mut sorted: Vec<[i32; 3]> = found.iter().map(|&(_, p)| p).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let mut counts = vec![0usize; sorted.len()];
        let mut count = |o: &super::Seen| {
            if o.id != m.id && o.alive && o.species == Species::Villager {
                for q in [o.job, o.bed, o.potential_job, o.meeting]
                    .into_iter()
                    .flatten()
                {
                    if let Ok(i) = sorted.binary_search(&q) {
                        counts[i] += 1;
                    }
                }
            }
        };
        match w.others_villagers {
            Some(slots) => {
                slots.iter().for_each(|&i| count(&w.others[i as usize]));
            }
            None => w.others.iter().for_each(count),
        }
        let no_others = crate::fast_hash::FxHashMap::default();
        found.retain(|&(poi, p)| {
            let idx = sorted.binary_search(&p).expect("a candidate");
            tickets(m, &no_others, p) + counts[idx] < poi.max_tickets()
        });
    }
    found.sort_by_key(|&(_, p)| dist_sqr(p, c));
    found
}
/// `PoiManager.getInRange(poiType -> true, center, radius, IS_OCCUPIED)`: the
/// POIs within `radius` of `center` that some villager holds a ticket on
/// (`taken`, from [`others_tickets`]), in scan order.
pub(super) fn occupied_pois_in_range(
    w: &MobWorld,
    taken: &crate::fast_hash::FxHashMap<[i32; 3], usize>,
    center: [i32; 3],
    radius: i32,
) -> Vec<[i32; 3]> {
    let mut found = Vec::new();
    let mut lists = Vec::new();
    let r2 = i64::from(radius) * i64::from(radius);
    let y0 = (center[1] - radius).max(w.world.bottom_y());
    let y1 = (center[1] + radius).min(w.world.top_y() - 1);
    for qz in (center[2] - radius) >> 4..=(center[2] + radius) >> 4 {
        for qx in (center[0] - radius) >> 4..=(center[0] + radius) >> 4 {
            chunk_pois(w, (qx, qz), y0, y1, &mut lists, |_, p| {
                if (p[0] - center[0]).abs() <= radius
                    && (p[2] - center[2]).abs() <= radius
                    && dist_sqr(p, center) <= r2
                    && taken.get(&p).is_some_and(|&n| n > 0)
                {
                    found.push(p);
                }
            });
        }
    }
    found
}
/// The POI blocks in the block box `lo..=hi`, in scan order (`chunk_pois`): every
/// POI block the box holds, whatever its type. The parallel mob tick's planner
/// asks which points of interest a villager could claim in one tick.
pub fn pois_in_block_box(w: &MobWorld, lo: [i32; 3], hi: [i32; 3]) -> Vec<[i32; 3]> {
    let y0 = lo[1].max(w.world.bottom_y());
    let y1 = hi[1].min(w.world.top_y() - 1);
    if lo[0] > hi[0] || y0 > y1 || lo[2] > hi[2] {
        return Vec::new();
    }
    let mut lists = Vec::new();
    let mut out = Vec::new();
    for qz in (lo[2] >> 4)..=(hi[2] >> 4) {
        for qx in (lo[0] >> 4)..=(hi[0] >> 4) {
            chunk_pois(w, (qx, qz), y0, y1, &mut lists, |_, p| {
                if (lo[0]..=hi[0]).contains(&p[0]) && (lo[2]..=hi[2]).contains(&p[2]) {
                    out.push(p);
                }
            });
        }
    }
    out
}
/// `PoiManager.exists(pos, predicate)`.
fn poi_exists(m: &Mob, w: &MobWorld, p: [i32; 3], f: PoiFilter) -> bool {
    poi_at(w, p[0], p[1], p[2]).is_some_and(|poi| poi_matches(m, f, poi, w.professions))
}
/// `BlockPos.closerToCenterThan(position, d)`.
pub(super) fn closer_to_center(p: [i32; 3], at: Vec3, d: f64) -> bool {
    let c = Vec3::new(
        f64::from(p[0]) + 0.5,
        f64::from(p[1]) + 0.5,
        f64::from(p[2]) + 0.5,
    );
    c.distance_squared(at) < d * d
}
fn manhattan(a: [i32; 3], b: [i32; 3]) -> i32 {
    super::brain::manhattan(a, b)
}
/// The village sections: sections holding a taken village POI.
pub(super) fn village_sections(m: &Mob, w: &MobWorld) -> super::village_index::Villages {
    let mut own = Vec::new();
    if let Some(mm) = mem_ref(m) {
        for s in [
            &mm.job_site,
            &mm.potential_job_site,
            &mm.home,
            &mm.meeting_point,
        ] {
            if let Some(&p) = s.get()
                && poi_at(w, p[0], p[1], p[2]).is_some()
            {
                own.push([p[0] >> 4, p[1] >> 4, p[2] >> 4]);
            }
        }
    }
    super::village_index::Villages::new(w, &own)
}
/// `PoiManager.sectionsToVillage`: the Chebyshev distance in sections to a
/// village section, at most 7.
pub(super) fn sections_to_village(villages: &super::village_index::Villages, s: [i32; 3]) -> i32 {
    villages.distance(s)
}

/// A memory a gate or behaviour conditions on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mem {
    VisibleBabies,
    InteractionTarget,
    BreedTarget,
    Home,
}
fn mem_present(m: &Mob, which: Mem) -> bool {
    let Some(mm) = mem_ref(m) else { return false };
    match which {
        Mem::VisibleBabies => mm.visible_villager_babies.present(),
        Mem::InteractionTarget => mm.interaction_target.present(),
        Mem::BreedTarget => mm.breed_target.present(),
        Mem::Home => mm.home.present(),
    }
}
fn mem_erase(m: &mut Mob, which: Mem) {
    let mm = mem(m);
    match which {
        Mem::VisibleBabies => mm.visible_villager_babies.clear(),
        Mem::InteractionTarget => mm.interaction_target.clear(),
        Mem::BreedTarget => mm.breed_target.clear(),
        Mem::Home => mm.home.clear(),
    }
}

/// `GateBehavior`: `RunOne` (shuffled, run one) and the ordered gates.
#[derive(Clone, Debug)]
struct Gate {
    running: bool,
    /// Entry condition: this memory must be absent.
    absent: Option<Mem>,
    /// Erased when the gate stops.
    erase: Option<Mem>,
    shuffled: bool,
    random: LegacyRandom,
    kids: Vec<(B, i32, f64)>,
}
impl Gate {
    fn run_one(seed: i64, kids: Vec<(B, i32)>) -> Self {
        Self {
            running: false,
            absent: None,
            erase: None,
            shuffled: true,
            random: LegacyRandom::new(seed),
            kids: kids.into_iter().map(|(b, w)| (b, w, 0.0)).collect(),
        }
    }
    fn ordered(seed: i64, erase: Mem, kid: B) -> Self {
        Self {
            running: false,
            absent: None,
            erase: Some(erase),
            shuffled: false,
            random: LegacyRandom::new(seed),
            kids: vec![(kid, 1, 0.0)],
        }
    }
    fn try_start(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        if self.absent.is_some_and(|a| mem_present(m, a)) {
            return false;
        }
        self.running = true;
        if self.shuffled {
            // ShufflingList.shuffle: a fresh weight for each entry in the
            // current order, then a stable sort.
            for k in &mut self.kids {
                let r = self.random.next_float();
                k.2 = -horizon_core::jmath::pow(f64::from(r), f64::from(1.0_f32 / k.1 as f32));
            }
            self.kids.sort_by(|a, b| a.2.total_cmp(&b.2));
        }
        for k in &mut self.kids {
            if !k.0.running() && k.0.try_start(m, cx) {
                break;
            }
        }
        true
    }
    fn tick_or_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        for k in &mut self.kids {
            if k.0.running() {
                k.0.tick_or_stop(m, cx);
            }
        }
        if !self.kids.iter().any(|k| k.0.running()) {
            self.do_stop(m, cx);
        }
    }
    fn do_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        self.running = false;
        for k in &mut self.kids {
            if k.0.running() {
                k.0.do_stop(m, cx);
            }
        }
        if let Some(e) = self.erase {
            mem_erase(m, e);
        }
    }
}

/// `SetEntityLookTarget`'s predicates.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LookAt {
    Species(Species),
    Player,
    Category(&'static str),
}
/// `InteractWith`'s targets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Interact {
    Villager,
    BreedVillager,
    Cat,
}
/// The fixed behaviours whose only state is their running flag (OneShots
/// stop in the same tick).
#[derive(Clone, Debug)]
enum B {
    Swim(Timed),
    InteractWithDoor {
        running: bool,
        last_node: Option<PathNode>,
        cooldown: i32,
    },
    LookAtTargetSink(Timed),
    PanicTrigger(Timed),
    WakeUp(bool),
    ReactToBell(bool),
    SetRaidStatus(bool),
    ValidatePoi {
        running: bool,
        filter: PoiFilter,
        which: PoiMem,
    },
    MoveToTargetSink {
        t: Timed,
        cooldown: i32,
        path: Option<Path>,
        last_target: Option<[i32; 3]>,
        speed: f32,
    },
    PoiCompetitorScan(bool),
    FollowTradingPlayer(Timed),
    GoToWantedItem(bool),
    AcquirePoi {
        running: bool,
        filter: PoiFilter,
        /// The memory filled (and checked absent): job site, home, meeting.
        poi: PoiFilter,
        only_adult: bool,
        event: bool,
        next: i64,
        retries: Vec<([i32; 3], Retry)>,
    },
    GoToPotentialJobSite(Timed),
    YieldJobSite(bool),
    AssignProfession(bool),
    ResetProfession(bool),
    Gate(Box<Gate>),
    InteractWith {
        running: bool,
        kind: Interact,
    },
    VillageBoundStroll {
        running: bool,
        speed: f32,
        xz: i32,
        y: i32,
    },
    WalkToLookTarget(bool),
    JumpOnBed {
        t: Timed,
        bed: Option<[i32; 3]>,
        time_left: i32,
        jumps: i32,
        cooldown: i32,
    },
    DoNothing(Timed),
    GiveGiftToHero {
        t: Timed,
        until_next: i32,
        given: bool,
        started: i64,
    },
    SetLookAndInteract(bool),
    ShowTrades {
        t: Timed,
        look_time: i32,
        /// `playerItemStack` (outer `None`: null) and `displayItems`,
        /// `cycleCounter`, `displayIndex`.
        player_item: Option<Option<std::sync::Arc<str>>>,
        items: Vec<crate::items::ItemStack>,
        cycle: i32,
        index: usize,
    },
    TradeWithVillager(Timed),
    MakeLove {
        t: Timed,
        birth: i64,
    },
    LookAtEntity {
        running: bool,
        what: LookAt,
    },
    UpdateActivity(bool),
    /// A mod's behavior (arismoko/horizon#824), wrapped by `mod_behaviors`.
    Mod(super::mod_behaviors::ModBehavior),
    WorkAtPoi {
        t: Timed,
        last_check: i64,
        /// `WorkAtComposter` (a farmer's package) rather than `WorkAtPoi`.
        composter: bool,
    },
    StrollAroundPoi {
        running: bool,
        next_ok: i64,
        max_dist: i32,
        which: PoiMem,
    },
    StrollToPoi {
        running: bool,
        next_ok: i64,
    },
    StrollToPoiList {
        running: bool,
        next_ok: i64,
    },
    HarvestFarmland {
        t: Timed,
        next_ok: i64,
        target: Option<[i32; 3]>,
        valid: Vec<[i32; 3]>,
        worked: i32,
    },
    UseBonemeal {
        t: Timed,
        next_work: i64,
        last_session: i64,
        worked: i32,
        crop: Option<[i32; 3]>,
    },
    WalkToBlockMemory {
        running: bool,
        which: PoiMem,
        speed: f32,
        close: i32,
        too_far: i32,
        too_long: i64,
    },
    SleepInBed {
        t: Timed,
        next_ok: i64,
    },
    ClosestHomeAsWalkTarget {
        running: bool,
        last_update: i64,
        cache: Vec<([i32; 3], i64)>,
    },
    InsideBrownianWalk {
        running: bool,
        random: LegacyRandom,
    },
    GoToClosestVillage(bool),
    TriggerGate {
        running: bool,
        random: LegacyRandom,
        kids: Vec<(B, i32, f64)>,
    },
    SocializeAtBell(bool),
    CalmDown(bool),
    WalkAwayFrom {
        running: bool,
        hostile: bool,
    },
    RingBell(bool),
    ResetRaidStatus(bool),
    /// `BehaviorBuilder.sequence(triggerIf(raid condition), then)`.
    RaidSequence {
        running: bool,
        victory: bool,
        then: Box<B>,
    },
    MoveToSkySeeingSpot {
        running: bool,
        speed: f32,
    },
    Celebrate(Timed),
    LocateHidingPlace {
        running: bool,
        radius: i32,
        speed: f32,
        close: i32,
    },
    SetHiddenState {
        running: bool,
        hidden: i32,
    },
    PlayTag(bool),
}
/// `AcquirePoi.JitteredLinearRetry`.
#[derive(Clone, Copy, Debug, Default)]
struct Retry {
    previous: i64,
    next: i64,
    delay: i32,
}
impl Retry {
    fn new(cx: &mut Bx, now: i64) -> Self {
        let mut r = Self::default();
        r.mark(cx, now);
        r
    }
    fn mark(&mut self, cx: &mut Bx, now: i64) {
        self.previous = now;
        let suggested = self.delay + cx.level.random().next_int_bound(40).unwrap_or(0) + 40;
        self.delay = suggested.min(400);
        self.next = now + i64::from(self.delay);
    }
}

fn one(f: impl FnOnce() -> bool, running: &mut bool) -> bool {
    let r = f();
    if r {
        *running = true;
    }
    r
}

impl B {
    fn running(&self) -> bool {
        match self {
            B::Swim(t)
            | B::LookAtTargetSink(t)
            | B::PanicTrigger(t)
            | B::FollowTradingPlayer(t)
            | B::GoToPotentialJobSite(t)
            | B::DoNothing(t)
            | B::TradeWithVillager(t)
            | B::Celebrate(t) => t.running,
            B::MoveToTargetSink { t, .. }
            | B::GiveGiftToHero { t, .. }
            | B::ShowTrades { t, .. }
            | B::WorkAtPoi { t, .. }
            | B::HarvestFarmland { t, .. }
            | B::UseBonemeal { t, .. }
            | B::JumpOnBed { t, .. }
            | B::MakeLove { t, .. }
            | B::SleepInBed { t, .. } => t.running,
            B::InteractWithDoor { running, .. }
            | B::ValidatePoi { running, .. }
            | B::AcquirePoi { running, .. }
            | B::InteractWith { running, .. }
            | B::VillageBoundStroll { running, .. }
            | B::LookAtEntity { running, .. }
            | B::StrollAroundPoi { running, .. }
            | B::StrollToPoi { running, .. }
            | B::StrollToPoiList { running, .. }
            | B::WalkToBlockMemory { running, .. }
            | B::ClosestHomeAsWalkTarget { running, .. }
            | B::InsideBrownianWalk { running, .. }
            | B::TriggerGate { running, .. }
            | B::WalkAwayFrom { running, .. }
            | B::RaidSequence { running, .. }
            | B::MoveToSkySeeingSpot { running, .. }
            | B::LocateHidingPlace { running, .. }
            | B::SetHiddenState { running, .. } => *running,
            B::WakeUp(r)
            | B::ReactToBell(r)
            | B::SetRaidStatus(r)
            | B::PoiCompetitorScan(r)
            | B::GoToWantedItem(r)
            | B::YieldJobSite(r)
            | B::AssignProfession(r)
            | B::ResetProfession(r)
            | B::WalkToLookTarget(r)
            | B::SetLookAndInteract(r)
            | B::UpdateActivity(r)
            | B::GoToClosestVillage(r)
            | B::SocializeAtBell(r)
            | B::CalmDown(r)
            | B::RingBell(r)
            | B::ResetRaidStatus(r)
            | B::PlayTag(r) => *r,
            B::Mod(e) => e.running(),
            B::Gate(g) => g.running,
        }
    }
    /// `OneShot` behaviours stop at their first tick.
    fn one_shot_stop(&mut self) -> bool {
        match self {
            B::InteractWithDoor { running, .. }
            | B::ValidatePoi { running, .. }
            | B::AcquirePoi { running, .. }
            | B::InteractWith { running, .. }
            | B::VillageBoundStroll { running, .. }
            | B::LookAtEntity { running, .. }
            | B::StrollAroundPoi { running, .. }
            | B::StrollToPoi { running, .. }
            | B::StrollToPoiList { running, .. }
            | B::WalkToBlockMemory { running, .. }
            | B::ClosestHomeAsWalkTarget { running, .. }
            | B::InsideBrownianWalk { running, .. }
            | B::TriggerGate { running, .. }
            | B::WalkAwayFrom { running, .. }
            | B::RaidSequence { running, .. }
            | B::MoveToSkySeeingSpot { running, .. }
            | B::LocateHidingPlace { running, .. }
            | B::SetHiddenState { running, .. }
            | B::GoToClosestVillage(running)
            | B::SocializeAtBell(running)
            | B::CalmDown(running)
            | B::RingBell(running)
            | B::ResetRaidStatus(running)
            | B::PlayTag(running)
            | B::WakeUp(running)
            | B::ReactToBell(running)
            | B::SetRaidStatus(running)
            | B::PoiCompetitorScan(running)
            | B::GoToWantedItem(running)
            | B::YieldJobSite(running)
            | B::AssignProfession(running)
            | B::ResetProfession(running)
            | B::WalkToLookTarget(running)
            | B::SetLookAndInteract(running)
            | B::UpdateActivity(running) => {
                *running = false;
                true
            }
            _ => false,
        }
    }

    fn try_start(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        let now = cx.now;
        match self {
            B::Gate(g) => g.try_start(m, cx),
            B::Mod(e) => e.try_start(m, cx.w, cx.level.random(), cx.now),
            // -- Behaviours with a duration.
            B::Swim(t) => {
                if !swim_condition(m) {
                    return false;
                }
                t.begin(cx.level.random(), cx.now);
                true
            }
            B::LookAtTargetSink(t) => {
                if !mem(m).look_target.present() {
                    return false;
                }
                t.begin(cx.level.random(), cx.now);
                true
            }
            B::PanicTrigger(t) => {
                t.begin(cx.level.random(), cx.now);
                // VillagerPanicTrigger.start
                if panic_condition(m) {
                    if !brain_mut(m).is_active(Act::Panic) {
                        let mm = mem(m);
                        mm.path.clear();
                        mm.walk_target.clear();
                        mm.look_target.clear();
                        mm.breed_target.clear();
                        mm.interaction_target.clear();
                    }
                    brain_mut(m).set_active_if_possible(Act::Panic);
                }
                true
            }
            B::MoveToTargetSink {
                t,
                cooldown,
                path,
                last_target,
                speed,
            } => {
                let mm = mem(m);
                if mm.path.present() || !mm.walk_target.present() {
                    return false;
                }
                // checkExtraStartConditions
                if *cooldown > 0 {
                    *cooldown -= 1;
                    return false;
                }
                let walk = mm.walk_target.value().unwrap();
                let reached = reached(m, cx.w, &walk);
                if !reached && compute_path(m, cx.w, cx.now, &walk, path, speed, cant_reach) {
                    *last_target = walk.target.block(cx.w);
                    t.begin(cx.level.random(), cx.now);
                    // start
                    mem(m).path.set_opt(path.clone());
                    m.nav_move_to_path(cx.w, path.clone(), f64::from(*speed));
                    return true;
                }
                let mm = mem(m);
                mm.walk_target.clear();
                if reached {
                    mm.cant_reach_walk_target_since.clear();
                }
                false
            }
            B::FollowTradingPlayer(t) => {
                if !follow_trading_condition(m, cx.w) {
                    return false;
                }
                t.begin(cx.level.random(), cx.now);
                follow_trading_player(m);
                true
            }
            B::GoToPotentialJobSite(t) => {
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
            B::JumpOnBed {
                t,
                bed,
                time_left,
                jumps,
                cooldown,
            } => {
                let mm = mem(m);
                let Some(nearest) = mm.nearest_bed.value() else {
                    return false;
                };
                if mm.walk_target.present() || !m.is_baby() {
                    return false;
                }
                t.begin(cx.level.random(), cx.now);
                *bed = Some(nearest);
                *time_left = 100;
                *jumps = 3 + cx.level.random().next_int_bound(4).unwrap_or(0);
                *cooldown = 0;
                mem(m).walk_target.set(WalkTarget::block(nearest, 0.5, 0));
                true
            }
            B::DoNothing(t) => {
                t.begin(cx.level.random(), cx.now);
                true
            }
            B::GiveGiftToHero {
                t,
                until_next,
                given,
                started,
            } => {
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
            B::ShowTrades {
                t,
                look_time,
                cycle,
                index,
                ..
            } => {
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
            B::TradeWithVillager(t) => {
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
            B::MakeLove { t, birth } => {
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
            B::WorkAtPoi {
                t,
                last_check,
                composter,
            } => {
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
                if *composter {
                    cx.events.push(MobEvent::WorkAtComposter {
                        mob: m.id,
                        pos: site,
                    });
                }
                restock_if_due(m, cx.w, cx.events);
                true
            }
            B::HarvestFarmland {
                t,
                next_ok,
                target,
                valid,
                ..
            } => {
                let mm = mem(m);
                if mm.look_target.present()
                    || mm.walk_target.present()
                    || !mm.secondary_job_site.present()
                {
                    return false;
                }
                if !cx.w.can_grief(m.id) || !super::villager::is_farmer(m) {
                    return false;
                }
                *valid = farmland_around(m, cx.w);
                *target = pick_farmland(valid, cx);
                let Some(p) = *target else { return false };
                t.begin(cx.level.random(), cx.now);
                if now > *next_ok {
                    let mm = mem(m);
                    mm.look_target.set(Tracker::Block(p));
                    mm.walk_target.set(WalkTarget::block(p, 0.5, 1));
                }
                true
            }
            B::UseBonemeal {
                t,
                next_work,
                last_session,
                worked,
                crop,
            } => {
                let mm = mem(m);
                if mm.look_target.present() || mm.walk_target.present() {
                    return false;
                }
                // Checked every 10 ticks, and not within 160 ticks of the last session.
                // Checking whether `(age - delta, age]` crossed a 10-tick boundary
                // matches `age % 10 == 0` when `delta == 1` and avoids phase-lock/stretch under DAB.
                let age = i64::from(m.age);
                if !crossed_period(age, cx.delta, 10)
                    || (*last_session != 0 && *last_session + 160 > age)
                {
                    return false;
                }
                if super::villager::ext(m).is_none_or(|e| e.count_item("minecraft:bone_meal") == 0)
                {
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
            // -- OneShots.
            B::InteractWithDoor {
                running,
                last_node,
                cooldown,
            } => {
                if !mem(m).path.present() {
                    return false;
                }
                let (from, next) = {
                    let Some(path) = m.ai.nav.path.as_ref() else {
                        return false;
                    };
                    if path.next == 0 || path.is_done() {
                        return false;
                    }
                    let next = path.next_node();
                    if *last_node == Some(next) {
                        *cooldown = 20;
                    } else {
                        *cooldown -= 1;
                        if *cooldown > 0 {
                            return false;
                        }
                    }
                    *last_node = Some(next);
                    (path.nodes[path.next - 1], next)
                };
                interact_with_doors(m, cx, from, next);
                *running = true;
                true
            }
            B::WakeUp(r) => one(
                || {
                    if !brain_mut(m).is_active(Act::Rest) && super::villager::sleeping(m) {
                        super::villager::stop_sleeping(m, cx.w, cx.events);
                        mem(m).last_woken.set(now);
                        true
                    } else {
                        false
                    }
                },
                r,
            ),
            B::ReactToBell(r) => one(
                || {
                    if !mem(m).heard_bell_time.present() {
                        return false;
                    }
                    if !super::villager::raid_nearby(m) {
                        brain_mut(m).set_active_if_possible(Act::Hide);
                    }
                    true
                },
                r,
            ),
            B::SetRaidStatus(r) => one(
                || {
                    if cx.level.random().next_int_bound(20).unwrap_or(0) != 0 {
                        return false;
                    }
                    match super::villager::raid_state(m) {
                        Some(true) => {
                            let b = brain_mut(m);
                            b.default_activity = Act::Raid;
                            b.set_active_if_possible(Act::Raid);
                        }
                        Some(false) => {
                            let b = brain_mut(m);
                            b.default_activity = Act::PreRaid;
                            b.set_active_if_possible(Act::PreRaid);
                        }
                        None => {}
                    }
                    true
                },
                r,
            ),
            B::ValidatePoi {
                running,
                filter,
                which,
            } => validate_poi(m, cx, *filter, which, running),
            B::PoiCompetitorScan(r) => one(|| scan_job_competitors(m, cx), r),
            B::GoToWantedItem(r) => one(
                || {
                    // `GoToWantedItem.create`: `body.canPickUpLoot()` and
                    // `item.closerThan(body, 4)`.
                    let Some(at) = wanted_item_target(m) else {
                        return false;
                    };
                    let mm = mem(m);
                    if mm.walk_target.present() {
                        return false;
                    }
                    // The item's eye height is 0.2125.
                    mm.look_target.set(Tracker::Point([
                        at[0],
                        at[1] + ItemEntity::EYE_HEIGHT,
                        at[2],
                    ]));
                    mm.walk_target.set(WalkTarget {
                        target: Tracker::Point(at),
                        speed: 0.5,
                        close: 0,
                    });
                    true
                },
                r,
            ),
            B::AcquirePoi {
                running,
                filter,
                poi,
                only_adult,
                event,
                next,
                retries,
            } => {
                let mm = mem(m);
                let (target_present, validate_present) = match poi {
                    PoiFilter::Acquirable => {
                        (mm.potential_job_site.present(), mm.job_site.present())
                    }
                    PoiFilter::Home => (mm.home.present(), false),
                    PoiFilter::Meeting => (mm.meeting_point.present(), false),
                    PoiFilter::Held => unreachable!(),
                };
                if target_present || validate_present {
                    return false;
                }
                if *only_adult && m.is_baby() {
                    return false;
                }
                if *next == 0 {
                    *next = cx.w.game_time
                        + i64::from(cx.level.random().next_int_bound(20).unwrap_or(0));
                    return false;
                }
                if cx.w.game_time < *next {
                    return false;
                }
                *next = now + 20 + i64::from(cx.level.random().next_int_bound(20).unwrap_or(0));
                retries.retain(|(_, r)| now - r.previous < 400);
                let w = cx.w;
                let mut found = pois_in_range(m, w, *filter, 48, |_| true);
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
                if *poi == PoiFilter::Home {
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
                        super::villager::ext_mut(m)
                            .released_pois
                            .retain(|p| *p != target);
                        super::villager::clear_memory_dimension(m, key);
                        if *event {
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
            B::YieldJobSite(r) => one(|| yield_job_site(m, cx), r),
            B::AssignProfession(r) => assign_profession(m, cx, r),
            B::ResetProfession(r) => one(|| reset_profession(m, cx), r),
            B::InteractWith { running, kind } => {
                let mm = mem(m);
                if mm.walk_target.present() || !mm.visible_mobs.present() {
                    return false;
                }
                let kind = *kind;
                if kind == Interact::BreedVillager && !super::villager::can_breed_in(m, cx.w) {
                    return false;
                }
                let w = cx.w;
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
                *running = true;
                true
            }
            B::VillageBoundStroll {
                running,
                speed,
                xz,
                y,
            } => {
                if mem(m).walk_target.present() {
                    return false;
                }
                let w = cx.w;
                let here = block_of(m.position);
                let section = [here[0] >> 4, here[1] >> 4, here[2] >> 4];
                let villages = village_sections(m, w);
                let pos = if sections_to_village(&villages, section) <= 1 {
                    m.land_random_pos(w, *xz, *y)
                } else {
                    let best = closest_section(&villages, section, 2);
                    if best != section {
                        let to = [
                            f64::from(best[0] * 16 + 8) + 0.5,
                            f64::from(best[1] * 16 + 8),
                            f64::from(best[2] * 16 + 8) + 0.5,
                        ];
                        m.default_random_pos_towards(
                            w,
                            *xz,
                            *y,
                            to,
                            f64::from(std::f32::consts::FRAC_PI_2),
                        )
                    } else {
                        m.land_random_pos(w, *xz, *y)
                    }
                };
                mem(m)
                    .walk_target
                    .set_opt(pos.map(|p| WalkTarget::point(p, *speed, 0)));
                *running = true;
                true
            }
            B::WalkToLookTarget(r) => one(
                || {
                    let mm = mem(m);
                    if mm.walk_target.present() {
                        return false;
                    }
                    let Some(look) = mm.look_target.value() else {
                        return false;
                    };
                    mm.walk_target.set(WalkTarget {
                        target: look,
                        speed: 0.5,
                        close: 2,
                    });
                    true
                },
                r,
            ),
            B::SetLookAndInteract(r) => one(
                || {
                    let mm = mem(m);
                    if mm.interaction_target.present() || !mm.visible_mobs.present() {
                        return false;
                    }
                    let w = cx.w;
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
                },
                r,
            ),
            B::LookAtEntity { running, what } => {
                let mm = mem(m);
                if mm.look_target.present() || !mm.visible_mobs.present() {
                    return false;
                }
                let what = *what;
                let w = cx.w;
                let found = find_closest(m, w, |m, who| {
                    let ok = match (what, who) {
                        (LookAt::Player, Who::Player) => true,
                        (LookAt::Species(sp), Who::Mob(id)) => {
                            w.seen(id).is_some_and(|s| s.species == sp)
                        }
                        (LookAt::Category(c), Who::Mob(id)) => {
                            w.seen(id).is_some_and(|s| s.category == c)
                        }
                        _ => false,
                    };
                    ok && w
                        .target_info(who)
                        .is_some_and(|t| t.position.distance_squared(m.position) <= 64.0)
                });
                let Some(t) = found else { return false };
                mem(m).look_target.set(Tracker::Entity(t, true));
                *running = true;
                true
            }
            B::UpdateActivity(r) => {
                brain_mut(m).update_from_schedule(cx.w.game_time, cx.w.day_time);
                *r = true;
                true
            }
            B::StrollAroundPoi {
                running,
                next_ok,
                max_dist,
                which,
            } => {
                let Some(site) = which.get(m) else {
                    return false;
                };
                if !closer_to_center(site, m.position, f64::from(*max_dist)) {
                    return false;
                }
                if now <= *next_ok {
                    *running = true;
                    return true;
                }
                let pos = m.land_random_pos(cx.w, 8, 6);
                mem(m)
                    .walk_target
                    .set_opt(pos.map(|p| WalkTarget::point(p, 0.4, 1)));
                *next_ok = now + 180;
                *running = true;
                true
            }
            B::StrollToPoi { running, next_ok } => {
                let Some(site) = mem(m).job_site.value() else {
                    return false;
                };
                if !closer_to_center(site, m.position, 10.0) {
                    return false;
                }
                if now <= *next_ok {
                    *running = true;
                    return true;
                }
                mem(m).walk_target.set(WalkTarget::block(site, 0.4, 1));
                *next_ok = now + 80;
                *running = true;
                true
            }
            B::StrollToPoiList { running, next_ok } => {
                let mm = mem(m);
                let (Some(list), Some(site)) = (mm.secondary_job_site.value(), mm.job_site.value())
                else {
                    return false;
                };
                if list.is_empty() {
                    return false;
                }
                let target = list[cx
                    .level
                    .random()
                    .next_int_bound(list.len() as i32)
                    .unwrap_or(0) as usize];
                if !closer_to_center(site, m.position, 6.0) {
                    return false;
                }
                if now > *next_ok {
                    mem(m).walk_target.set(WalkTarget::block(target, 0.5, 1));
                    *next_ok = now + 100;
                }
                *running = true;
                true
            }
            B::WalkToBlockMemory {
                running,
                which,
                speed,
                close,
                too_far,
                too_long,
            } => {
                let r = walk_to_block_memory(m, cx, *which, *speed, *close, *too_far, *too_long);
                *running = r;
                r
            }
            B::SleepInBed { t, next_ok } => {
                if m.extra.mount.is_some() {
                    return false;
                }
                let mm = mem(m);
                let Some(home) = mm.home.value() else {
                    return false;
                };
                if let Some(woken) = mm.last_woken.value() {
                    let since = cx.w.game_time - woken;
                    if since > 0 && since < 100 {
                        return false;
                    }
                }
                let w = cx.w;
                if !(closer_to_center(home, m.position, 2.0)
                    && w.block_name(home[0], home[1], home[2]).ends_with("_bed")
                    && w.prop(home[0], home[1], home[2], "occupied") != Some("true"))
                {
                    return false;
                }
                t.begin(cx.level.random(), cx.now);
                if now > *next_ok {
                    close_doors(m, cx, None, None);
                    if super::villager::start_sleeping(m, home, w, cx.events) {
                        mem(m).last_slept.set(now);
                    }
                    let mm = mem(m);
                    mm.walk_target.clear();
                    mm.cant_reach_walk_target_since.clear();
                }
                true
            }
            B::ClosestHomeAsWalkTarget {
                running,
                last_update,
                cache,
            } => {
                let mm = mem(m);
                if mm.walk_target.present() || mm.home.present() {
                    return false;
                }
                if cx.w.game_time - *last_update < 20 {
                    return false;
                }
                let w = cx.w;
                let here = block_of(m.position);
                let homes = homes_in_range(m, w, 48);
                let Some(closest) = homes.iter().min_by_key(|p| dist_sqr(**p, here)).copied()
                else {
                    return false;
                };
                if dist_sqr(closest, here) <= 4 {
                    return false;
                }
                let mut tried = 0;
                *last_update =
                    cx.w.game_time + i64::from(cx.level.random().next_int_bound(20).unwrap_or(0));
                let mut targets = Vec::new();
                for p in homes {
                    if cache.iter().any(|(q, _)| *q == p) {
                        continue;
                    }
                    tried += 1;
                    if tried >= 5 {
                        continue;
                    }
                    cache.push((p, *last_update + 40));
                    targets.push(p);
                }
                let path = if targets.is_empty() {
                    None
                } else {
                    m.create_path_to_any(w, &targets, 1)
                };
                if let Some(path) = path.filter(|p| p.reached) {
                    mem(m)
                        .walk_target
                        .set(WalkTarget::block(path.target, 0.5, 1));
                } else if tried < 5 {
                    let limit = *last_update;
                    cache.retain(|(_, until)| *until >= limit);
                }
                *running = true;
                true
            }
            B::InsideBrownianWalk { running, random } => {
                if mem(m).walk_target.present() {
                    return false;
                }
                let w = cx.w;
                let here = block_of(m.position);
                if w.can_see_sky(here[0], here[1], here[2]) {
                    return false;
                }
                let mut poses = Vec::new();
                for z in -1..=1 {
                    for y in -1..=1 {
                        for x in -1..=1 {
                            poses.push([here[0] + x, here[1] + y, here[2] + z]);
                        }
                    }
                }
                // Collections.shuffle (its own random).
                for i in (1..poses.len()).rev() {
                    let j = random.next_int_bound(i as i32 + 1).unwrap_or(0) as usize;
                    poses.swap(i, j);
                }
                if let Some(p) = poses
                    .into_iter()
                    .find(|p| !w.can_see_sky(p[0], p[1], p[2]) && w.solid(p[0], p[1], p[2]))
                {
                    mem(m).walk_target.set(WalkTarget::block(p, 0.5, 0));
                }
                *running = true;
                true
            }
            B::GoToClosestVillage(r) => {
                if mem(m).walk_target.present() {
                    return false;
                }
                let w = cx.w;
                let villages = village_sections(m, w);
                let section_of = |p: [i32; 3]| [p[0] >> 4, p[1] >> 4, p[2] >> 4];
                let here = sections_to_village(&villages, section_of(block_of(m.position)));
                if here <= 1 {
                    return false;
                }
                let mut target = None;
                for _ in 0..5 {
                    let pos = m.land_random_pos_scored(w, 15, 7, |p| {
                        -f64::from(sections_to_village(&villages, section_of(p)))
                    });
                    if let Some(p) = pos {
                        let b = [
                            p[0].floor() as i32,
                            p[1].floor() as i32,
                            p[2].floor() as i32,
                        ];
                        let d = sections_to_village(&villages, section_of(b));
                        if d < here {
                            target = Some(p);
                            break;
                        }
                        if d == here {
                            target = Some(p);
                        }
                    }
                }
                if let Some(p) = target {
                    mem(m).walk_target.set(WalkTarget::point(p, 0.5, 4));
                }
                *r = true;
                true
            }
            B::TriggerGate {
                running,
                random,
                kids,
            } => {
                for k in kids.iter_mut() {
                    let r = random.next_float();
                    k.2 = -horizon_core::jmath::pow(f64::from(r), f64::from(1.0_f32 / k.1 as f32));
                }
                kids.sort_by(|a, b| a.2.total_cmp(&b.2));
                for k in kids.iter_mut() {
                    let fired = k.0.try_start(m, cx);
                    k.0.one_shot_stop();
                    if fired {
                        break;
                    }
                }
                *running = true;
                true
            }
            B::SocializeAtBell(r) => one(
                || {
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
                },
                r,
            ),
            B::CalmDown(r) => {
                let w = cx.w;
                let mm = mem(m);
                let scared = mm.hurt_by.present()
                    || mm.nearest_hostile.present()
                    || mm.hurt_by_entity.value().is_some_and(|e| {
                        w.target_info(e)
                            .is_some_and(|t| t.position.distance_squared(m.position) <= 36.0)
                    });
                if !scared {
                    let mm = mem(m);
                    mm.hurt_by.clear();
                    mm.hurt_by_entity.clear();
                    brain_mut(m).update_from_schedule(w.game_time, w.day_time);
                }
                *r = true;
                true
            }
            B::WalkAwayFrom { running, hostile } => {
                let w = cx.w;
                let mm = mem(m);
                let from = if *hostile {
                    mm.nearest_hostile.value()
                } else {
                    mm.hurt_by_entity.value()
                };
                let Some(from) = from else { return false };
                if mm.walk_target.present() {
                    return false;
                }
                let Some(avoid) = w.target_info(from).map(|t| t.position) else {
                    return false;
                };
                if m.position.distance_squared(avoid) >= 36.0 {
                    return false;
                }
                for _ in 0..10 {
                    if let Some(p) = m.land_random_pos_away(w, 16, 7, [avoid.x, avoid.y, avoid.z]) {
                        mem(m).walk_target.set(WalkTarget::point(p, 0.75, 0));
                        break;
                    }
                }
                *running = true;
                true
            }
            B::RingBell(r) => one(
                || {
                    let Some(bell) = mem(m).meeting_point.value() else {
                        return false;
                    };
                    if cx.level.random().next_float() <= 0.95 {
                        return false;
                    }
                    if dist_sqr(bell, block_of(m.position)) < 9
                        && cx.w.block_name(bell[0], bell[1], bell[2]) == "minecraft:bell"
                    {
                        cx.events.push(MobEvent::RingBell { bell });
                    }
                    true
                },
                r,
            ),
            B::ResetRaidStatus(r) => one(
                || {
                    if cx.level.random().next_int_bound(20).unwrap_or(0) != 0 {
                        return false;
                    }
                    if super::villager::raid_over_or_lost(m) {
                        let b = brain_mut(m);
                        b.default_activity = Act::Idle;
                        b.update_from_schedule(cx.w.game_time, cx.w.day_time);
                    }
                    true
                },
                r,
            ),
            B::RaidSequence {
                running,
                victory,
                then,
            } => {
                let state = super::villager::raid_status(m);
                let ok = if *victory {
                    state == super::villager::RAID_VICTORY
                } else {
                    state == super::villager::RAID || state == super::villager::PRE_RAID
                };
                if !ok {
                    return false;
                }
                let fired = then.try_start(m, cx);
                then.one_shot_stop();
                *running = fired;
                fired
            }
            B::MoveToSkySeeingSpot { running, speed } => {
                if mem(m).walk_target.present() {
                    return false;
                }
                let w = cx.w;
                let here = block_of(m.position);
                if w.can_see_sky(here[0], here[1], here[2]) {
                    return false;
                }
                for _ in 0..10 {
                    let p = [
                        here[0] + m.random.next_int_bound(20).unwrap_or(0) - 10,
                        here[1] + m.random.next_int_bound(6).unwrap_or(0) - 3,
                        here[2] + m.random.next_int_bound(20).unwrap_or(0) - 10,
                    ];
                    if no_blocks_above(m, w, p) {
                        mem(m).walk_target.set(WalkTarget::block(p, *speed, 0));
                        break;
                    }
                }
                *running = true;
                true
            }
            B::Celebrate(t) => {
                let here = block_of(m.position);
                if super::villager::raid_status(m) != super::villager::RAID_VICTORY
                    || !no_blocks_above(m, cx.w, here)
                {
                    return false;
                }
                t.begin(cx.level.random(), cx.now);
                true
            }
            B::LocateHidingPlace {
                running,
                radius,
                speed,
                close,
            } => {
                if mem(m).walk_target.present() {
                    return false;
                }
                let w = cx.w;
                let near = homes_in_range(m, w, *close + 1)
                    .into_iter()
                    .next()
                    .filter(|p| closer_to_center(*p, m.position, f64::from(*close)));
                let place = near
                    .or_else(|| {
                        let mut all = homes_in_range(m, w, *radius);
                        // Util.toShuffledList with the mob's random.
                        for i in (2..=all.len()).rev() {
                            let j = m.random.next_int_bound(i as i32).unwrap_or(0) as usize;
                            all.swap(i - 1, j);
                        }
                        all.into_iter().next()
                    })
                    .or_else(|| mem(m).home.value());
                if let Some(p) = place {
                    let far = !closer_to_center(p, m.position, f64::from(*close));
                    let mm = mem(m);
                    mm.path.clear();
                    mm.look_target.clear();
                    mm.breed_target.clear();
                    mm.interaction_target.clear();
                    mm.hiding_place.set(p);
                    if far {
                        mm.walk_target.set(WalkTarget::block(p, *speed, *close));
                    }
                }
                *running = true;
                true
            }
            B::SetHiddenState { running, hidden } => {
                let mm = mem(m);
                let (Some(place), Some(heard)) =
                    (mm.hiding_place.value(), mm.heard_bell_time.value())
                else {
                    return false;
                };
                let timed_out = heard + 300 <= now;
                if *hidden <= 300 && !timed_out {
                    if dist_sqr(place, block_of(m.position)) < 9 {
                        *hidden += 1;
                    }
                } else {
                    let mm = mem(m);
                    mm.heard_bell_time.clear();
                    mm.hiding_place.clear();
                    brain_mut(m).update_from_schedule(cx.w.game_time, cx.w.day_time);
                    *hidden = 0;
                }
                *running = true;
                true
            }
            B::PlayTag(r) => one(
                || {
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
                },
                r,
            ),
        }
    }

    fn tick_or_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        if self.one_shot_stop() {
            return;
        }
        let now = cx.now;
        match self {
            B::Gate(g) => g.tick_or_stop(m, cx),
            B::Mod(e) => e.tick_or_stop(m, cx.w, cx.now),
            B::Swim(t) => {
                if now > t.end || !swim_condition(m) {
                    self.do_stop(m, cx);
                } else if m.random.next_float() < 0.8 {
                    m.ai.jump = true;
                }
            }
            B::LookAtTargetSink(t) => {
                let visible = match mem(m).look_target.value() {
                    Some(look) => tracker_visible(m, cx.w, look),
                    None => false,
                };
                if now > t.end || !visible {
                    self.do_stop(m, cx);
                } else if let Some(at) = mem(m).look_target.value().and_then(|l| l.position(cx.w)) {
                    m.look_at(at);
                }
            }
            B::PanicTrigger(t) => {
                if now > t.end || !panic_condition(m) {
                    self.do_stop(m, cx);
                } else {
                    let next_check = &mut brain_mut(m).panic_next_check;
                    if *next_check == i64::MIN {
                        *next_check = ceil_multiple(now, 100);
                    }
                    if now >= *next_check {
                        *next_check = next_multiple(now, 100);
                        cx.events.push(MobEvent::GolemCheck {
                            mob: m.id,
                            needed: 3,
                        });
                    }
                }
            }
            B::MoveToTargetSink {
                t,
                path,
                last_target,
                speed,
                ..
            } => {
                let still = path.is_some()
                    && last_target.is_some()
                    && mem(m)
                        .walk_target
                        .value()
                        .is_some_and(|walk| !m.ai.nav.is_done() && !reached(m, cx.w, &walk));
                if now > t.end || !still {
                    self.do_stop(m, cx);
                    return;
                }
                // tick
                let has_nav_path = m.ai.nav.path.is_some();
                if !same_path(path.as_ref(), m.ai.nav.path.as_ref()) {
                    let new_path = m.ai.nav.path.clone();
                    *path = new_path.clone();
                    mem(m).path.set_opt(new_path);
                }
                if has_nav_path
                    && let Some(last) = *last_target
                    && let Some(walk) = mem(m).walk_target.value()
                    && let Some(now_target) = walk.target.block(cx.w)
                {
                    let d = manhattan_sq(now_target, last);
                    if d > 4 && compute_path(m, cx.w, cx.now, &walk, path, speed, cant_reach) {
                        *last_target = Some(now_target);
                        mem(m).path.set_opt(path.clone());
                        m.nav_move_to_path(cx.w, path.clone(), f64::from(*speed));
                    }
                }
            }
            B::FollowTradingPlayer(_) => {
                if !follow_trading_condition(m, cx.w) {
                    self.do_stop(m, cx);
                } else {
                    follow_trading_player(m);
                }
            }
            B::GoToPotentialJobSite(t) => {
                let site = mem(m).potential_job_site.value();
                if now > t.end || site.is_none() {
                    self.do_stop(m, cx);
                } else if let Some(p) = site {
                    let mm = mem(m);
                    mm.look_target.set(Tracker::Block(p));
                    mm.walk_target.set(WalkTarget::block(p, 0.5, 1));
                }
            }
            B::JumpOnBed {
                bed,
                time_left,
                jumps,
                cooldown,
                ..
            } => {
                let w = cx.w;
                let here = block_of(m.position);
                let jumpable = |p: [i32; 3]| w.block_name(p[0], p[1], p[2]).ends_with("_bed");
                let on_or_over = jumpable(here) || jumpable([here[0], here[1] - 1, here[2]]);
                let still = m.is_baby()
                    && bed.is_some_and(jumpable)
                    && (on_or_over || *time_left > 0)
                    && (!on_or_over || *jumps > 0);
                if !still {
                    self.do_stop(m, cx);
                    return;
                }
                if !on_or_over {
                    *time_left -= 1;
                } else if *cooldown > 0 {
                    *cooldown -= 1;
                } else if jumpable(here) {
                    m.ai.jump = true;
                    *jumps -= 1;
                    *cooldown = 5;
                }
            }
            B::DoNothing(t) => {
                if now > t.end {
                    self.do_stop(m, cx);
                }
            }
            B::GiveGiftToHero {
                t, given, started, ..
            } => {
                if now > t.end || !hero_visible(m, cx.w) || *given {
                    self.do_stop(m, cx);
                    return;
                }
                let Some(p) = cx.w.selected_player().cloned() else {
                    return;
                };
                mem(m).look_target.set(Tracker::Entity(Who::Player, true));
                let close = {
                    let a = block_of(p.position);
                    let b = block_of(m.position);
                    let d = (a[0] - b[0]).pow(2) + (a[1] - b[1]).pow(2) + (a[2] - b[2]).pow(2);
                    f64::from(d) < 25.0
                };
                if close {
                    if now - *started > 20 {
                        cx.events.push(MobEvent::ThrowGift {
                            table: super::villager::gift_table(m, cx.w.mob_maps),
                            from: [m.position.x, m.eye_y() - 0.3, m.position.z],
                            to: [p.position.x, p.position.y, p.position.z],
                        });
                        *given = true;
                    }
                } else {
                    let mm = mem(m);
                    mm.look_target.set(Tracker::Entity(Who::Player, true));
                    mm.walk_target.set(WalkTarget {
                        target: Tracker::Entity(Who::Player, true),
                        speed: 0.5,
                        close: 5,
                    });
                }
            }
            B::ShowTrades {
                t,
                look_time,
                player_item,
                items,
                cycle,
                index,
            } => {
                let still = show_trades_condition(m, cx.w)
                    && *look_time > 0
                    && mem(m).interaction_target.present();
                if now > t.end || !still {
                    self.do_stop(m, cx);
                    return;
                }
                if let Some(target) = mem(m).interaction_target.value() {
                    mem(m).look_target.set(Tracker::Entity(target, true));
                }
                // findItemsToDisplay: the trades the player's item pays for.
                let current = cx.w.selected_player().and_then(|p| p.main_hand.clone());
                // getOffers makes the trades on first use: the level rolls
                // them, and the cost is compared from the next tick on.
                let unset = m.extra.trade.as_ref().is_none_or(|t| t.unset);
                if current.is_some() && unset {
                    cx.events.push(MobEvent::VillagerOffers { mob: m.id });
                } else if player_item.as_ref() != Some(&current) {
                    *player_item = Some(current.clone());
                    items.clear();
                    if let Some(held) = &current {
                        if let Some(trade) = &m.extra.trade {
                            for offer in &trade.offers {
                                if !offer.out_of_stock()
                                    && (offer.base_cost_a.stack.item == *held
                                        || offer
                                            .cost_b
                                            .as_ref()
                                            .is_some_and(|c| c.stack.item == *held))
                                {
                                    items.push(offer.result.clone());
                                }
                            }
                        }
                        if let Some(first) = items.first() {
                            *look_time = 900;
                            m.extra.set_main_hand_stack(Some(first.clone()));
                            super::finalize::set_drop_chance(
                                m,
                                super::equip::Slot::MainHand.index(),
                                0.0,
                            );
                        }
                    }
                }
                if !items.is_empty() {
                    // displayCyclingItems
                    if items.len() >= 2 {
                        *cycle += 1;
                        if *cycle >= 40 {
                            *index += 1;
                            *cycle = 0;
                            if *index > items.len() - 1 {
                                *index = 0;
                            }
                            m.extra.set_main_hand_stack(Some(items[*index].clone()));
                            super::finalize::set_drop_chance(
                                m,
                                super::equip::Slot::MainHand.index(),
                                0.0,
                            );
                        }
                    }
                } else {
                    // clearHeldItem; no offer matches: look for a while only.
                    m.extra.set_main_hand(None);
                    super::finalize::set_drop_chance(
                        m,
                        super::equip::Slot::MainHand.index(),
                        0.085,
                    );
                    *look_time = (*look_time).min(40);
                }
                *look_time -= 1;
            }
            B::TradeWithVillager(t) => {
                if now > t.end || !villager_target_valid(m, cx.w, Mem::InteractionTarget) {
                    self.do_stop(m, cx);
                    return;
                }
                if let Some(target) = mem(m).interaction_target.value()
                    && let Some(i) = cx.w.target_info(target)
                    && i.position.distance_squared(m.position) <= 5.0
                {
                    let Who::Mob(other) = target else { return };
                    lock_gaze(m, target, cx);
                    cx.events.push(MobEvent::VillagerMeet { mob: m.id, other });
                }
            }
            B::MakeLove { birth, .. } => {
                if now > *birth || !breeding_possible(m, cx.w) {
                    self.do_stop(m, cx);
                    return;
                }
                let Some(target) = mem(m).breed_target.value() else {
                    return;
                };
                let Who::Mob(partner) = target else { return };
                if cx
                    .w
                    .target_info(target)
                    .is_some_and(|t| t.position.distance_squared(m.position) <= 5.0)
                {
                    lock_gaze(m, target, cx);
                    if now >= *birth {
                        // The parent's half happens in its own tick: it eats,
                        // takes a bed for the child, picks its type and rests.
                        super::villager::eat_and_digest_in(m, cx.w);
                        let child = take_bed_for_child(m, cx.w).map(|bed| {
                            // Villager.getBreedOffspring: half the biome's type,
                            // a quarter each parent's, custom type id included.
                            let roll = m.random.next_double();
                            let inherited_from = if roll < 0.5 {
                                None
                            } else if roll < 0.75 {
                                Some(m.id)
                            } else {
                                Some(partner)
                            };
                            m.extra.age = 6000;
                            (bed, inherited_from)
                        });
                        cx.events.push(MobEvent::VillagerBirth {
                            parent: m.id,
                            partner,
                            child,
                        });
                    } else if m.random.next_int_bound(35).unwrap_or(1) == 0 {
                        // Entity event 12 for the partner, then this villager:
                        // AbstractVillager.addParticlesAroundSelf(HEART).
                        let mut bodies = Vec::new();
                        if let Some(t) = cx.w.target_info(target) {
                            let (min, max) = (t.bounds.min_position(), t.bounds.max_position());
                            bodies.push((partner, t.position, max.x - min.x, max.y - min.y));
                        }
                        bodies.push((
                            m.id,
                            m.position,
                            f64::from(m.width()),
                            f64::from(m.height()),
                        ));
                        for (mob, feet, width, height) in bodies {
                            cx.events.push(MobEvent::AroundSelf {
                                mob,
                                event: 12,
                                kind: "heart",
                                feet: [feet.x, feet.y, feet.z],
                                width,
                                height,
                                burst: crate::particles::Burst::VILLAGER,
                            });
                        }
                    }
                }
            }
            B::WorkAtPoi { t, .. } => {
                let still = mem(m)
                    .job_site
                    .value()
                    .is_some_and(|site| closer_to_center(site, m.position, 1.73));
                if now > t.end || !still {
                    self.do_stop(m, cx);
                }
            }
            B::HarvestFarmland {
                t,
                next_ok,
                target,
                valid,
                worked,
            } => {
                if now > t.end || *worked >= 200 {
                    self.do_stop(m, cx);
                    return;
                }
                if target.is_none_or(|p| closer_to_center(p, m.position, 1.0)) {
                    harvest_tick(m, cx, next_ok, target, valid);
                    *worked += 1;
                }
            }
            B::SleepInBed { .. } => {
                let still = mem(m).home.value().is_some_and(|bed| {
                    brain_mut(m).is_active(Act::Rest)
                        && m.position.y > f64::from(bed[1]) + 0.4
                        && closer_to_center(bed, m.position, 1.14)
                });
                if !still {
                    self.do_stop(m, cx);
                }
            }
            B::Celebrate(t) => {
                if now > t.end || !super::villager::raid_nearby(m) {
                    self.do_stop(m, cx);
                    return;
                }
                if m.random.next_int_bound(100).unwrap_or(1) == 0 {
                    m.voice("entity.villager.celebrate", cx.events);
                }
                if m.random.next_int_bound(200).unwrap_or(1) == 0
                    && no_blocks_above(m, cx.w, block_of(m.position))
                {
                    let color = m.random.next_int_bound(16).unwrap_or(0) as usize;
                    let flight = m.random.next_int_bound(3).unwrap_or(0) as u8;
                    cx.events.push(MobEvent::Firework {
                        at: [m.position.x, m.eye_y(), m.position.z],
                        color,
                        flight,
                    });
                }
            }
            B::UseBonemeal {
                t,
                next_work,
                worked,
                crop,
                ..
            } => {
                // canStillUse: fewer than 80 work cycles and a crop to work on.
                if now > t.end || *worked >= 80 || crop.is_none() {
                    self.do_stop(m, cx);
                    return;
                }
                let Some(p) = *crop else { return };
                if now >= *next_work && closer_to_center(p, m.position, 1.0) {
                    // BoneMealItem.growCrop with the villager's bone meal; the
                    // game grows it and, when it did, calls `bonemeal_grown`.
                    if super::villager::ext(m)
                        .is_some_and(|e| e.count_item("minecraft:bone_meal") > 0)
                    {
                        cx.events.push(MobEvent::Bonemeal { mob: m.id, pos: p });
                    }
                    *worked += 1;
                }
            }
            _ => {}
        }
    }

    fn do_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        if self.one_shot_stop() {
            return;
        }
        let now = cx.now;
        match self {
            B::Gate(g) => g.do_stop(m, cx),
            B::Mod(e) => e.do_stop(m, cx.w),
            B::Swim(t) | B::DoNothing(t) => t.running = false,
            B::PanicTrigger(t) => {
                t.running = false;
                let panicking = panic_condition(m);
                let next_check = &mut brain_mut(m).panic_next_check;
                if !panicking {
                    *next_check = i64::MIN;
                } else if cx.delta == 1 && now >= *next_check {
                    // Match vanilla when ticking every tick: a 60-tick duration stop on an exact
                    // multiple of 100 does not retroactively fire on the restart tick.
                    *next_check = next_multiple(now, 100);
                }
            }
            B::JumpOnBed {
                t,
                bed,
                time_left,
                jumps,
                cooldown,
            } => {
                t.running = false;
                *bed = None;
                *time_left = 0;
                *jumps = 0;
                *cooldown = 0;
            }
            B::SleepInBed { t, next_ok } => {
                t.running = false;
                if super::villager::sleeping(m) {
                    super::villager::stop_sleeping(m, cx.w, cx.events);
                    mem(m).last_woken.set(now);
                    *next_ok = now + 40;
                }
            }
            B::Celebrate(t) => {
                t.running = false;
                brain_mut(m).update_from_schedule(cx.w.game_time, cx.w.day_time);
            }
            B::LookAtTargetSink(t) => {
                t.running = false;
                mem(m).look_target.clear();
            }
            B::MoveToTargetSink {
                t, cooldown, path, ..
            } => {
                t.running = false;
                if let Some(walk) = mem(m).walk_target.value()
                    && !reached(m, cx.w, &walk)
                    && m.ai.nav.stuck
                {
                    *cooldown = cx.level.random().next_int_bound(40).unwrap_or(0);
                }
                m.nav_stop();
                let mm = mem(m);
                mm.walk_target.clear();
                mm.path.clear();
                *path = None;
            }
            B::FollowTradingPlayer(t) => {
                t.running = false;
                let mm = mem(m);
                mm.walk_target.clear();
                mm.look_target.clear();
            }
            B::GoToPotentialJobSite(t) => {
                t.running = false;
                mem(m).potential_job_site.clear();
                super::villager::clear_memory_dimension(m, "minecraft:potential_job_site");
            }
            B::GiveGiftToHero { t, until_next, .. } => {
                t.running = false;
                *until_next = 600 + cx.level.random().next_int_bound(6001).unwrap_or(0);
                let mm = mem(m);
                mm.interaction_target.clear();
                mm.walk_target.clear();
                mm.look_target.clear();
            }
            B::ShowTrades { t, player_item, .. } => {
                t.running = false;
                mem(m).interaction_target.clear();
                // clearHeldItem
                m.extra.set_main_hand(None);
                super::finalize::set_drop_chance(m, super::equip::Slot::MainHand.index(), 0.085);
                *player_item = None;
            }
            B::TradeWithVillager(t) => {
                t.running = false;
                mem(m).interaction_target.clear();
            }
            B::MakeLove { t, .. } => {
                t.running = false;
                mem(m).breed_target.clear();
            }
            B::UseBonemeal {
                t, last_session, ..
            } => {
                t.running = false;
                m.extra.set_main_hand(None);
                *last_session = i64::from(m.age);
            }
            B::WorkAtPoi { t, .. } => t.running = false,
            B::HarvestFarmland {
                t, next_ok, worked, ..
            } => {
                t.running = false;
                *worked = 0;
                let mm = mem(m);
                mm.look_target.clear();
                mm.walk_target.clear();
                *next_ok = now + 40;
            }
            _ => {}
        }
    }
}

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
#[cfg(test)]
#[path = "villager_farming_tests.rs"]
mod farming_tests;

/// `HarvestFarmland.validFarmlandAroundVillager`: ripe crops and bare
/// farmland around the villager.
fn farmland_around(m: &Mob, w: &MobWorld) -> Vec<[i32; 3]> {
    let mut valid = Vec::new();
    for x in -1..=1 {
        for y in -1..=1 {
            for z in -1..=1 {
                let p = [
                    (m.position.x + f64::from(x)).floor() as i32,
                    (m.position.y + f64::from(y)).floor() as i32,
                    (m.position.z + f64::from(z)).floor() as i32,
                ];
                if farmland_valid(w, p) {
                    valid.push(p);
                }
            }
        }
    }
    valid
}
/// Farmland subclasses include mod templates.
fn farmland(w: &MobWorld, p: [i32; 3]) -> bool {
    w.facts
        .get(w.world.block(p[0], p[1], p[2]))
        .has_class("FarmlandBlock")
}
/// `HarvestFarmland.validPos`: a ripe CropBlock or air above farmland.
#[horizon_mod_api_macros::replaceable]
fn farmland_valid(w: &MobWorld, p: [i32; 3]) -> bool {
    super::villager::ripe_crop(w, p)
        || w.facts.is_air(w.world.block(p[0], p[1], p[2])) && farmland(w, [p[0], p[1] - 1, p[2]])
}
/// `HarvestFarmland.getValidFarmland`: one picked by the level random.
fn pick_farmland(valid: &[[i32; 3]], cx: &mut Bx) -> Option<[i32; 3]> {
    if valid.is_empty() {
        return None;
    }
    let i = cx
        .level
        .random()
        .next_int_bound(valid.len() as i32)
        .unwrap_or(0) as usize;
    Some(valid[i])
}
/// A tagged BlockItem plants its block's default state.
fn seed_crop(w: &MobWorld, item: &str) -> Option<horizon_world::registry::BlockStateId> {
    let items = w.items?;
    if !items.item_in_tag("minecraft:villager_plantable_seeds", item) {
        return None;
    }
    items.get(item)?.block
}
/// `HarvestFarmland.tick` at the farmland: harvest a ripe crop, sow bare
/// farmland, and move on from a growing crop.
#[horizon_mod_api_macros::replaceable]
fn harvest_tick(
    m: &mut Mob,
    cx: &mut Bx,
    next_ok: &mut i64,
    target: &mut Option<[i32; 3]>,
    valid: &mut Vec<[i32; 3]>,
) {
    let Some(p) = *target else { return };
    if cx.now <= *next_ok {
        return;
    }
    let w = cx.w;
    let ripe = super::villager::ripe_crop(w, p);
    let air = w.facts.is_air(w.world.block(p[0], p[1], p[2]));
    let growing = !ripe && super::villager::crop(w, p);
    if ripe {
        cx.events.push(MobEvent::BreakBlock {
            pos: p,
            drop: true,
            by: None,
            breaker: Some(m.id),
        });
    }
    if air && farmland(w, [p[0], p[1] - 1, p[2]]) {
        let e = super::villager::ext_mut(m);
        if let Some((slot, crop)) = e
            .inventory
            .iter()
            .enumerate()
            .filter(|(_, s)| s.count > 0)
            .find_map(|(i, s)| seed_crop(w, &s.item).map(|crop| (i, crop)))
        {
            e.inventory[slot].count -= 1;
            if e.inventory[slot].count == 0 {
                e.inventory.remove(slot);
            }
            cx.events.push(MobEvent::SetBlock {
                pos: p,
                state: crop,
            });
            cx.events.push(MobEvent::GameEvent {
                event: "minecraft:block_place",
                at: p.map(|v| f64::from(v) + 0.5),
                source: m.id,
                state: crop,
            });
            // HarvestFarmland.tick: CROP_PLANTED on SoundSource.BLOCKS.
            cx.events.push(MobEvent::SourcedSound(
                "item.crop.plant",
                mod_api::SoundSource::Blocks,
                [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])],
                1.0,
                1.0,
            ));
        }
    }
    if growing {
        valid.retain(|q| *q != p);
        *target = pick_farmland(valid, cx);
        if let Some(q) = *target {
            *next_ok = cx.now + 20;
            let mm = mem(m);
            mm.walk_target.set(WalkTarget::block(q, 0.5, 1));
            mm.look_target.set(Tracker::Block(q));
        }
    }
}
/// `UseBonemeal.validPos`: a `CropBlock` below its max age.
fn bonemeal_valid(w: &MobWorld, p: [i32; 3]) -> bool {
    super::villager::crop(w, p) && !super::villager::ripe_crop(w, p)
}
/// `UseBonemeal.pickNextTarget`: one of the valid blocks around the villager,
/// each equally likely (reservoir sampling with the level random).
fn pick_bonemeal_crop(m: &Mob, cx: &mut Bx) -> Option<[i32; 3]> {
    pick_bonemeal_crop_at(block_of(m.position), cx.level.random(), |p| {
        bonemeal_valid(cx.w, p)
    })
}
/// `UseBonemeal.pickNextTarget` over `center`'s 3x3x3 with a level random
/// and a validity test of the caller's own: the grow tick's repick, which
/// the game runs as `BoneMealItem.growCrop` ran it, before any later draw.
pub fn pick_bonemeal_crop_at(
    center: [i32; 3],
    random: &mut LevelRandom,
    mut valid: impl FnMut([i32; 3]) -> bool,
) -> Option<[i32; 3]> {
    let mut result = None;
    let mut count = 0;
    for x in -1..=1 {
        for y in -1..=1 {
            for z in -1..=1 {
                let p = [center[0] + x, center[1] + y, center[2] + z];
                if valid(p) {
                    count += 1;
                    if random.next_int_bound(count).unwrap_or(1) == 0 {
                        result = Some(p);
                    }
                }
            }
        }
    }
    result
}
/// `UseBonemeal.setCurrentCropAsTarget`.
fn bonemeal_target(m: &mut Mob, crop: Option<[i32; 3]>) {
    if let Some(p) = crop {
        let mm = mem(m);
        mm.look_target.set(Tracker::Block(p));
        mm.walk_target.set(WalkTarget::block(p, 0.5, 1));
    }
}
/// The remembered POI positions a behaviour reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PoiMem {
    Job,
    Potential,
    Home,
    Meeting,
}
impl PoiMem {
    fn get(self, m: &Mob) -> Option<[i32; 3]> {
        let mm = mem_ref(m)?;
        match self {
            PoiMem::Job => mm.job_site.value(),
            PoiMem::Potential => mm.potential_job_site.value(),
            PoiMem::Home => mm.home.value(),
            PoiMem::Meeting => mm.meeting_point.value(),
        }
    }
    fn clear(self, m: &mut Mob) {
        let mm = mem(m);
        match self {
            PoiMem::Job => mm.job_site.clear(),
            PoiMem::Potential => mm.potential_job_site.clear(),
            PoiMem::Home => mm.home.clear(),
            PoiMem::Meeting => mm.meeting_point.clear(),
        }
    }
}
fn dist_sqr(a: [i32; 3], b: [i32; 3]) -> i64 {
    manhattan_sq(a, b)
}
/// Every bed head within `radius` (`PoiManager.getInRange(HOME, ..., ANY)`),
/// in the order of a scan of the cube: y, then z, then x.
fn homes_in_range(m: &Mob, w: &MobWorld, radius: i32) -> Vec<[i32; 3]> {
    let c = block_of(m.position);
    let r2 = i64::from(radius) * i64::from(radius);
    let mut out = Vec::new();
    let mut lists = Vec::new();
    let y0 = (c[1] - radius).max(w.world.bottom_y());
    let y1 = (c[1] + radius).min(w.world.top_y() - 1);
    for qz in (c[2] - radius) >> 4..=(c[2] + radius) >> 4 {
        for qx in (c[0] - radius) >> 4..=(c[0] + radius) >> 4 {
            chunk_pois(w, (qx, qz), y0, y1, &mut lists, |poi, p| {
                if poi == Poi::Vanilla(PoiType::Home) && dist_sqr(p, c) <= r2 {
                    out.push(p);
                }
            });
        }
    }
    out.sort_unstable_by_key(|p| (p[1], p[2], p[0]));
    out
}
/// `MoveToSkySeeingSpot.hasNoBlocksAbove`.
fn no_blocks_above(m: &Mob, w: &MobWorld, p: [i32; 3]) -> bool {
    w.can_see_sky(p[0], p[1], p[2])
        && f64::from(w.motion_blocking_height(p[0], p[2])) <= m.position.y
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
/// The scan order of POI candidates (before the nearest-first sort).
fn pois_scan_order(_m: &Mob, found: &[(Poi, [i32; 3])]) -> Vec<usize> {
    (0..found.len()).collect()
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
/// `BehaviorUtils.findSectionClosestToVillage`.
pub(super) fn closest_section(
    villages: &super::village_index::Villages,
    center: [i32; 3],
    radius: i32,
) -> [i32; 3] {
    let here = sections_to_village(villages, center);
    let mut best: Option<([i32; 3], i32)> = None;
    for z in center[2] - radius..=center[2] + radius {
        for y in center[1] - radius..=center[1] + radius {
            for x in center[0] - radius..=center[0] + radius {
                let s = [x, y, z];
                let d = sections_to_village(villages, s);
                if d < here && best.is_none_or(|(_, b)| d < b) {
                    best = Some((s, d));
                }
            }
        }
    }
    best.map_or(center, |(s, _)| s)
}

// ---- Packages -----------------------------------------------------------

fn timed(min: i32, max: i32) -> Timed {
    Timed::new(min, max)
}
fn run_one(seed: i64, kids: Vec<(B, i32)>) -> B {
    B::Gate(Box::new(Gate::run_one(seed, kids)))
}
fn look_at(what: LookAt) -> B {
    B::LookAtEntity {
        running: false,
        what,
    }
}
/// `getMinimalLookBehavior`.
fn look_minimal(seed: i64) -> B {
    run_one(
        seed,
        vec![
            (look_at(LookAt::Species(Species::Villager)), 2),
            (look_at(LookAt::Player), 2),
            (B::DoNothing(timed(30, 60)), 8),
        ],
    )
}
/// `getFullLookBehavior`.
fn look_full(seed: i64) -> B {
    run_one(
        seed,
        vec![
            (look_at(LookAt::Species(Species::Cat)), 8),
            (look_at(LookAt::Species(Species::Villager)), 2),
            (look_at(LookAt::Player), 2),
            (look_at(LookAt::Category("creature")), 1),
            (look_at(LookAt::Category("water_creature")), 1),
            (look_at(LookAt::Category("axolotls")), 1),
            (look_at(LookAt::Category("underground_water_creature")), 1),
            (look_at(LookAt::Category("water_ambient")), 1),
            (look_at(LookAt::Category("monster")), 1),
            (B::DoNothing(timed(30, 60)), 2),
        ],
    )
}
fn stroll(speed: f32, xz: i32, y: i32) -> B {
    B::VillageBoundStroll {
        running: false,
        speed,
        xz,
        y,
    }
}
fn walk_to(which: PoiMem, speed: f32, close: i32, too_far: i32, too_long: i64) -> B {
    B::WalkToBlockMemory {
        running: false,
        which,
        speed,
        close,
        too_far,
        too_long,
    }
}
fn trigger_gate(seed: i64, kids: Vec<(B, i32)>) -> B {
    B::TriggerGate {
        running: false,
        random: LegacyRandom::new(seed),
        kids: kids.into_iter().map(|(b, w)| (b, w, 0.0)).collect(),
    }
}
fn gift() -> B {
    B::GiveGiftToHero {
        t: timed(100, 100),
        until_next: 600,
        given: false,
        started: 0,
    }
}
fn show_trades() -> B {
    B::ShowTrades {
        t: timed(400, 1600),
        look_time: 0,
        player_item: None,
        items: Vec::new(),
        cycle: 0,
        index: 0,
    }
}
fn interact(kind: Interact) -> B {
    B::InteractWith {
        running: false,
        kind,
    }
}
fn trade_gate(seed: i64) -> B {
    B::Gate(Box::new(Gate::ordered(
        seed,
        Mem::InteractionTarget,
        B::TradeWithVillager(timed(60, 60)),
    )))
}
fn jump_on_bed() -> B {
    B::JumpOnBed {
        t: timed(60, 60),
        bed: None,
        time_left: 0,
        jumps: 0,
        cooldown: 0,
    }
}
fn move_to_target_sink(min: i32, max: i32) -> B {
    B::MoveToTargetSink {
        t: timed(min, max),
        cooldown: 0,
        path: None,
        last_target: None,
        speed: 0.0,
    }
}
fn acquire(filter: PoiFilter, poi: PoiFilter, only_adult: bool, event: bool) -> B {
    B::AcquirePoi {
        running: false,
        filter,
        poi,
        only_adult,
        event,
        next: 0,
        retries: Vec::new(),
    }
}
fn validate(filter: PoiFilter, which: PoiMem) -> B {
    B::ValidatePoi {
        running: false,
        filter,
        which,
    }
}
/// `VillagerGoalPackages`: the behaviours of every activity, in iteration
/// order. `speedModifier` is 0.5 throughout.
fn packages(baby: bool, seed: i64, farmer: bool) -> Vec<Entry> {
    let mut v: Vec<Entry> = Vec::new();
    let mut add = |prio: i32, act: Act, b: B| v.push(Entry { prio, act, b });
    if baby {
        // PLAY
        let p = Act::Play;
        add(0, p, move_to_target_sink(80, 120));
        add(5, p, look_full(seed));
        add(5, p, B::PlayTag(false));
        let mut play = Gate::run_one(
            seed,
            vec![
                (interact(Interact::Villager), 2),
                (interact(Interact::Cat), 1),
                (stroll(0.5, 10, 7), 1),
                (B::WalkToLookTarget(false), 1),
                (jump_on_bed(), 2),
                (B::DoNothing(timed(20, 40)), 2),
            ],
        );
        play.absent = Some(Mem::VisibleBabies);
        add(5, p, B::Gate(Box::new(play)));
        add(99, p, B::UpdateActivity(false));
    } else {
        // WORK
        let w = Act::Work;
        add(5, w, look_minimal(seed));
        add(
            5,
            w,
            run_one(
                seed,
                vec![
                    (
                        B::WorkAtPoi {
                            t: timed(60, 60),
                            last_check: 0,
                            composter: farmer,
                        },
                        7,
                    ),
                    (
                        B::StrollAroundPoi {
                            running: false,
                            next_ok: 0,
                            max_dist: 4,
                            which: PoiMem::Job,
                        },
                        2,
                    ),
                    (
                        B::StrollToPoi {
                            running: false,
                            next_ok: 0,
                        },
                        5,
                    ),
                    (
                        B::StrollToPoiList {
                            running: false,
                            next_ok: 0,
                        },
                        5,
                    ),
                    (
                        B::HarvestFarmland {
                            t: timed(60, 60),
                            next_ok: 0,
                            target: None,
                            valid: Vec::new(),
                            worked: 0,
                        },
                        if farmer { 2 } else { 5 },
                    ),
                    (
                        B::UseBonemeal {
                            t: timed(60, 60),
                            next_work: 0,
                            last_session: 0,
                            worked: 0,
                            crop: None,
                        },
                        if farmer { 4 } else { 7 },
                    ),
                ],
            ),
        );
        add(10, w, show_trades());
        add(10, w, B::SetLookAndInteract(false));
        add(2, w, walk_to(PoiMem::Job, 0.5, 9, 100, 1200));
        add(3, w, gift());
        add(99, w, B::UpdateActivity(false));
    }
    // CORE
    let c = Act::Core;
    add(0, c, B::Swim(timed(60, 60)));
    add(
        0,
        c,
        B::InteractWithDoor {
            running: false,
            last_node: None,
            cooldown: 0,
        },
    );
    add(0, c, B::LookAtTargetSink(timed(45, 90)));
    add(0, c, B::PanicTrigger(timed(60, 60)));
    add(0, c, B::WakeUp(false));
    add(0, c, B::ReactToBell(false));
    add(0, c, B::SetRaidStatus(false));
    add(0, c, validate(PoiFilter::Held, PoiMem::Job));
    add(0, c, validate(PoiFilter::Acquirable, PoiMem::Potential));
    add(1, c, move_to_target_sink(150, 250));
    add(2, c, B::PoiCompetitorScan(false));
    add(3, c, B::FollowTradingPlayer(timed(i32::MAX, i32::MAX)));
    add(5, c, B::GoToWantedItem(false));
    add(
        6,
        c,
        acquire(PoiFilter::Acquirable, PoiFilter::Acquirable, true, false),
    );
    add(7, c, B::GoToPotentialJobSite(timed(1200, 1200)));
    add(8, c, B::YieldJobSite(false));
    add(
        10,
        c,
        acquire(PoiFilter::Home, PoiFilter::Home, false, true),
    );
    add(
        10,
        c,
        acquire(PoiFilter::Meeting, PoiFilter::Meeting, true, true),
    );
    add(10, c, B::AssignProfession(false));
    add(10, c, B::ResetProfession(false));
    // MEET
    let me = Act::Meet;
    add(
        2,
        me,
        trigger_gate(
            seed,
            vec![
                (
                    B::StrollAroundPoi {
                        running: false,
                        next_ok: 0,
                        max_dist: 40,
                        which: PoiMem::Meeting,
                    },
                    2,
                ),
                (B::SocializeAtBell(false), 2),
            ],
        ),
    );
    add(10, me, show_trades());
    add(10, me, B::SetLookAndInteract(false));
    add(2, me, walk_to(PoiMem::Meeting, 0.5, 6, 100, 200));
    add(3, me, gift());
    add(3, me, validate(PoiFilter::Meeting, PoiMem::Meeting));
    add(3, me, trade_gate(seed));
    add(5, me, look_full(seed));
    add(99, me, B::UpdateActivity(false));
    // REST
    let r = Act::Rest;
    add(2, r, walk_to(PoiMem::Home, 0.5, 1, 150, 1200));
    add(3, r, validate(PoiFilter::Home, PoiMem::Home));
    add(
        3,
        r,
        B::SleepInBed {
            t: timed(60, 60),
            next_ok: 0,
        },
    );
    let mut homeless = Gate::run_one(
        seed,
        vec![
            (
                B::ClosestHomeAsWalkTarget {
                    running: false,
                    last_update: 0,
                    cache: Vec::new(),
                },
                1,
            ),
            (
                B::InsideBrownianWalk {
                    running: false,
                    random: LegacyRandom::new(seed),
                },
                4,
            ),
            (B::GoToClosestVillage(false), 2),
            (B::DoNothing(timed(20, 40)), 2),
        ],
    );
    homeless.absent = Some(Mem::Home);
    add(5, r, B::Gate(Box::new(homeless)));
    add(5, r, look_minimal(seed));
    add(99, r, B::UpdateActivity(false));
    // IDLE
    let i = Act::Idle;
    add(
        2,
        i,
        run_one(
            seed,
            vec![
                (interact(Interact::Villager), 2),
                (interact(Interact::BreedVillager), 1),
                (interact(Interact::Cat), 1),
                (stroll(0.5, 10, 7), 1),
                (B::WalkToLookTarget(false), 1),
                (jump_on_bed(), 1),
                (B::DoNothing(timed(30, 60)), 1),
            ],
        ),
    );
    add(3, i, gift());
    add(3, i, B::SetLookAndInteract(false));
    add(3, i, show_trades());
    add(3, i, trade_gate(seed));
    add(
        3,
        i,
        B::Gate(Box::new(Gate::ordered(
            seed,
            Mem::BreedTarget,
            B::MakeLove {
                t: timed(350, 350),
                birth: 0,
            },
        ))),
    );
    add(5, i, look_full(seed));
    add(99, i, B::UpdateActivity(false));
    // PANIC
    let pa = Act::Panic;
    add(0, pa, B::CalmDown(false));
    add(
        1,
        pa,
        B::WalkAwayFrom {
            running: false,
            hostile: true,
        },
    );
    add(
        1,
        pa,
        B::WalkAwayFrom {
            running: false,
            hostile: false,
        },
    );
    add(3, pa, stroll(0.75, 2, 2));
    add(5, pa, look_minimal(seed));
    // PRE_RAID
    let pr = Act::PreRaid;
    add(0, pr, B::RingBell(false));
    add(
        0,
        pr,
        trigger_gate(
            seed,
            vec![
                (walk_to(PoiMem::Meeting, 0.75, 2, 150, 200), 6),
                (stroll(0.75, 10, 7), 2),
            ],
        ),
    );
    add(5, pr, look_minimal(seed));
    add(99, pr, B::ResetRaidStatus(false));
    // RAID
    let ra = Act::Raid;
    add(
        0,
        ra,
        B::RaidSequence {
            running: false,
            victory: true,
            then: Box::new(trigger_gate(
                seed,
                vec![
                    (
                        B::MoveToSkySeeingSpot {
                            running: false,
                            speed: 0.5,
                        },
                        5,
                    ),
                    (stroll(0.55, 10, 7), 2),
                ],
            )),
        },
    );
    add(0, ra, B::Celebrate(timed(600, 600)));
    add(
        2,
        ra,
        B::RaidSequence {
            running: false,
            victory: false,
            then: Box::new(B::LocateHidingPlace {
                running: false,
                radius: 24,
                speed: 0.7,
                close: 1,
            }),
        },
    );
    add(5, ra, look_minimal(seed));
    add(99, ra, B::ResetRaidStatus(false));
    // HIDE
    let h = Act::Hide;
    add(
        0,
        h,
        B::SetHiddenState {
            running: false,
            hidden: 0,
        },
    );
    add(
        1,
        h,
        B::LocateHidingPlace {
            running: false,
            radius: 32,
            speed: 0.625,
            close: 2,
        },
    );
    add(5, h, look_minimal(seed));
    v.sort_by_key(|e| (e.prio, e.act.slot()));
    v
}

// ---- Mod behaviors ------------------------------------------------------

/// The parts' behaviors for this villager's brain (arismoko/horizon#824): each joins the
/// list with its activity and priority, refused where the villager brain has
/// no such activity.
fn attach_behaviors(mob_id: &str, list: &mut Vec<Entry>) {
    super::mod_behaviors::attach_with(mob_id, |r| {
        let act = act_of(r.activity)?;
        list.push(Entry {
            prio: r.priority,
            act,
            b: B::Mod(super::mod_behaviors::ModBehavior::new(r)),
        });
        Ok(())
    });
}

/// The villager brain's slot for a mod-api activity.
fn act_of(activity: mod_api::Activity) -> Result<Act, mod_api::BehaviorRefusal> {
    use mod_api::Activity as A;
    Ok(match activity {
        A::Core => Act::Core,
        A::Idle => Act::Idle,
        A::Work => Act::Work,
        A::Play => Act::Play,
        A::Rest => Act::Rest,
        A::Meet => Act::Meet,
        A::Panic => Act::Panic,
        A::Raid => Act::Raid,
        A::PreRaid => Act::PreRaid,
        A::Hide => Act::Hide,
        other => return Err(mod_api::BehaviorRefusal::UnknownActivity(other)),
    })
}

/// The list's `(prio, activity, is a mod's)` keys, in `Brain.tick`'s start
/// order — the inspection the goal selector's `entries` gives goals' tests.
pub fn entry_keys(m: &Mob) -> Option<Vec<(i32, Act, bool)>> {
    brain(m).map(|b| {
        b.list
            .iter()
            .map(|e| (e.prio, e.act, matches!(e.b, B::Mod(_))))
            .collect()
    })
}

// ---- The probe's view ---------------------------------------------------

fn who(w: Who) -> String {
    super::brain::who(w)
}
fn pos(p: [i32; 3]) -> String {
    super::brain::pos(p)
}
fn tracker(t: Tracker) -> String {
    match t {
        Tracker::Entity(e, _) => who(e),
        Tracker::Block(p) => pos(p),
        Tracker::Point(v) => pos(v.map(|c| c.floor() as i32)),
    }
}
/// The active activities and the memories with values, as the oracle
/// prints them (`act core|idle`, `mem name=value...` sorted).
pub fn describe(m: &Mob) -> Option<(String, String)> {
    let b = brain(m)?;
    let mut acts = ["core", b.activity.name()];
    acts.sort_unstable();
    let mm = &b.mem;
    let mut out: Vec<String> = Vec::new();
    let mut put = |name: &str, value: String, ttl: i64| {
        if ttl == NEVER {
            out.push(format!("{name}={value}"));
        } else {
            out.push(format!("{name}={value}@{ttl}"));
        }
    };
    macro_rules! slot {
        ($name:expr, $s:expr, $f:expr) => {
            if let Some(v) = $s.get() {
                put($name, $f(v), $s.ttl);
            }
        };
    }
    slot!("home", mm.home, |p: &[i32; 3]| pos(*p));
    slot!("job_site", mm.job_site, |p: &[i32; 3]| pos(*p));
    slot!(
        "potential_job_site",
        mm.potential_job_site,
        |p: &[i32; 3]| pos(*p)
    );
    slot!("meeting_point", mm.meeting_point, |p: &[i32; 3]| pos(*p));
    slot!("secondary_job_site", mm.secondary_job_site, |l: &Vec<
        [i32; 3],
    >| format!(
        "n{}",
        l.len()
    ));
    slot!("mobs", mm.mobs, |l: &Vec<Who>| format!("n{}", l.len()));
    slot!("visible_mobs", mm.visible_mobs, |_: &Visible| {
        "NearestVisibleLivingEntities".to_string()
    });
    slot!(
        "visible_villager_babies",
        mm.visible_villager_babies,
        |l: &Vec<Who>| format!("n{}", l.len())
    );
    slot!(
        "nearest_players",
        mm.nearest_players,
        |l: &Vec<Who>| format!("n{}", l.len())
    );
    slot!(
        "nearest_visible_player",
        mm.nearest_visible_player,
        |e: &Who| who(*e)
    );
    slot!(
        "nearest_visible_targetable_player",
        mm.nearest_visible_targetable_player,
        |e: &Who| who(*e)
    );
    slot!(
        "nearest_visible_targetable_players",
        mm.nearest_visible_targetable_players,
        |l: &Vec<Who>| format!("n{}", l.len())
    );
    slot!("walk_target", mm.walk_target, |t: &WalkTarget| format!(
        "{}/{:x}/{}",
        tracker(t.target),
        t.speed.to_bits(),
        t.close
    ));
    slot!("look_target", mm.look_target, |t: &Tracker| tracker(*t));
    slot!("interaction_target", mm.interaction_target, |e: &Who| who(
        *e
    ));
    slot!("breed_target", mm.breed_target, |e: &Who| who(*e));
    slot!("path", mm.path, |p: &Path| format!("path{}", pos(p.target)));
    slot!(
        "doors_to_close",
        mm.doors_to_close,
        |l: &Vec<[i32; 3]>| format!("n{}", l.len())
    );
    slot!("nearest_bed", mm.nearest_bed, |p: &[i32; 3]| pos(*p));
    slot!("hurt_by", mm.hurt_by, |_: &i64| "DamageSource".to_string());
    slot!("hurt_by_entity", mm.hurt_by_entity, |e: &Who| who(*e));
    slot!("nearest_hostile", mm.nearest_hostile, |e: &Who| who(*e));
    slot!("hiding_place", mm.hiding_place, |p: &[i32; 3]| pos(*p));
    slot!("heard_bell_time", mm.heard_bell_time, |t: &i64| t
        .to_string());
    slot!(
        "cant_reach_walk_target_since",
        mm.cant_reach_walk_target_since,
        |t: &i64| t.to_string()
    );
    slot!(
        "golem_detected_recently",
        mm.golem_detected_recently,
        |t: &bool| t.to_string()
    );
    slot!("last_slept", mm.last_slept, |t: &i64| t.to_string());
    slot!("last_woken", mm.last_woken, |t: &i64| t.to_string());
    slot!("last_worked_at_poi", mm.last_worked_at_poi, |t: &i64| t
        .to_string());
    out.sort();
    Some((acts.join("|"), out.join(" ")))
}
/// `Villager.stopSleeping`: remember waking.
pub fn woken(m: &mut Mob, now: i64) {
    if brain(m).is_some() {
        mem(m).last_woken.set(now);
    }
}
/// `BellBlockEntity.updateEntities`: a bell rung within 32 blocks sets
/// `HEARD_BELL_TIME` to the game time.
pub fn heard_bell(m: &mut Mob, now: i64) {
    if brain(m).is_some() {
        mem(m).heard_bell_time.set(now);
    }
}
/// Whether `NearestItemSensor` is due for this villager (it is then reset).
pub fn take_item_scan(m: &mut Mob) -> bool {
    brain(m).is_some() && std::mem::take(&mut brain_mut(m).scan_items)
}
/// `NearestItemSensor.doTick`: the nearest wanted item in sight, or none.
pub fn set_wanted_item(m: &mut Mob, at: Option<[f64; 3]>) {
    mem(m).nearest_wanted_item.set_opt(at);
}
/// `GoToWantedItem.create`: `body.canPickUpLoot()` and
/// `item.closerThan(body, 4)`. In vanilla the sensor behind this
/// (`NearestItemSensor` via `Villager.wantsToPickUp`) has no
/// `canPickUpLoot` check, unlike `Piglin.wantsToPickUp`, so a stale
/// `NEAREST_VISIBLE_WANTED_ITEM` memory is ignored here, not targeted.
fn wanted_item_target(m: &Mob) -> Option<[f64; 3]> {
    if !m.can_pick_up_loot() {
        return None;
    }
    let at = mem_ref(m)?.nearest_wanted_item.value()?;
    (m.position.distance_squared(Vec3::new(at[0], at[1], at[2])) < 16.0).then_some(at)
}

#[cfg(test)]
mod wanted_item_target_tests {
    use super::*;

    #[test]
    fn a_villager_that_cannot_pick_up_loot_does_not_target_wanted_items() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        std::sync::Arc::make_mut(&mut kind).species = Species::Villager;
        let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
        mem(&mut m).nearest_wanted_item.set([1.0, 0.0, 0.0]);
        assert_eq!(wanted_item_target(&m), Some([1.0, 0.0, 0.0]));
        m.extra.pick_up_loot = false;
        assert_eq!(wanted_item_target(&m), None);
        // A stale memory is not targeted when loot pickup is off.
        assert_eq!(
            mem_ref(&m).and_then(|mm| mm.nearest_wanted_item.value()),
            Some([1.0, 0.0, 0.0])
        );
        // ...and the same memory is targeted again once the flag is back on.
        m.extra.pick_up_loot = true;
        assert_eq!(wanted_item_target(&m), Some([1.0, 0.0, 0.0]));
    }
}
/// What other villagers see of this one's brain.
pub fn potential_job_site(m: &Mob) -> Option<[i32; 3]> {
    mem_ref(m)
        .or_else(|| super::villager::ext(m)?.saved_memories.as_deref())
        .and_then(|mm| mm.potential_job_site.value())
}
/// Whether the villager holds `POTENTIAL_JOB_SITE` in its live or saved brain memories.
pub(super) fn has_potential_job_site(m: &Mob) -> bool {
    match mem_ref(m) {
        Some(mm) => mm.potential_job_site.present(),
        None => super::villager::ext(m)
            .and_then(|e| e.saved_memories.as_deref())
            .is_some_and(|saved| saved.potential_job_site.present()),
    }
}
/// Whether the villager currently has a `BREED_TARGET` memory.
pub(super) fn has_breed_target(m: &Mob) -> bool {
    mem_ref(m).is_some_and(|mm| mm.breed_target.present())
}
/// Whether `VillagerMakeLove` is actively running in this villager's brain.
pub(super) fn is_making_love(m: &Mob) -> bool {
    fn running(b: &B) -> bool {
        match b {
            B::MakeLove { t, .. } => t.running,
            B::Gate(g) => g.running && g.kids.iter().any(|(k, _, _)| running(k)),
            _ => false,
        }
    }
    brain(m).is_some_and(|b| b.list.iter().any(|e| running(&e.b)))
}
/// Whether the villager is panicking (threatened by a hostile, recently hurt, or in `Act::Panic`).
pub(super) fn is_panicking(m: &Mob) -> bool {
    panic_condition(m) || brain(m).is_some_and(|b| b.is_active(Act::Panic))
}
/// The memories other villagers read: the interaction target, the path's
/// nodes (while it is not done), whether a golem was seen lately and the
/// last sleep.
pub fn seen_memories(
    m: &Mob,
) -> (
    Option<Who>,
    Option<(Option<[i32; 3]>, [i32; 3])>,
    bool,
    Option<i64>,
) {
    let Some(mm) = mem_ref(m) else {
        return (None, None, false, None);
    };
    let path = mm
        .path
        .present()
        .then_some(m.ai.nav.path.as_ref())
        .flatten();
    let nodes = path.filter(|p| !p.is_done()).map(|p| {
        let n = |i: usize| [p.nodes[i].x, p.nodes[i].y, p.nodes[i].z];
        ((p.next > 0).then(|| n(p.next - 1)), n(p.next))
    });
    (
        mm.interaction_target.value(),
        nodes,
        mm.golem_detected_recently.present(),
        mm.last_slept.value(),
    )
}

#[cfg(test)]
mod poi_classification_tests {
    use super::*;
    use horizon_world::chunk::BlockState;

    #[test]
    fn taken_tickets_count_each_villagers_poi_memories() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        std::sync::Arc::make_mut(&mut kind).species = Species::Villager;
        let mut one = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
        mem(&mut one).job_site.set([5, 64, 5]);
        mem(&mut one).home.set([1, 64, 1]);
        mem(&mut one).meeting_point.set([9, 64, 9]);
        let mut two = Mob::new(2, kind.clone(), Vec3::ZERO, 0.0);
        mem(&mut two).home.set([1, 64, 1]);
        mem(&mut two).potential_job_site.set([5, 64, 5]);
        let mut cow = Mob::new(3, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        mem(&mut cow).home.set([1, 64, 1]);
        // A NoAI villager: no brain, its claims stay in the loaded memories.
        let mut four = Mob::new(4, kind.clone(), Vec3::ZERO, 0.0);
        let mut saved = Memories::default();
        saved.home.set([1, 64, 1]);
        crate::mobs::villager::ext_mut(&mut four).saved_memories = Some(Box::new(saved));
        let taken = taken_poi_tickets(&[one, two, cow, four]);
        assert_eq!(taken.get(&[1, 64, 1]), Some(&3));
        assert_eq!(taken.get(&[5, 64, 5]), Some(&2));
        assert_eq!(taken.get(&[9, 64, 9]), Some(&1));
        assert_eq!(taken.len(), 3);
    }

    #[test]
    fn unresolved_profession_does_not_claim_or_reset_a_job() {
        let mut mob = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        mob.extra.profession = super::super::villager::ProfessionState::from_id("example:engineer");
        assert!(!poi_matches(
            &mob,
            PoiFilter::Held,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        assert!(!poi_matches(
            &mob,
            PoiFilter::Acquirable,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        assert!(!can_reset_profession(
            &mob,
            crate::mobs::villager::profession_table()
        ));
        assert_eq!(mob.extra.profession.id(), "example:engineer");
    }

    #[test]
    fn vanilla_job_filters_and_capacity_remain_distinct() {
        let mut mob = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        assert!(!poi_matches(
            &mob,
            PoiFilter::Held,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        assert!(poi_matches(
            &mob,
            PoiFilter::Acquirable,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        mob.extra.profession = super::super::villager::ProfessionState::from_index(5);
        assert!(poi_matches(
            &mob,
            PoiFilter::Held,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        assert!(poi_matches(
            &mob,
            PoiFilter::Acquirable,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        assert!(!poi_matches(
            &mob,
            PoiFilter::Held,
            Poi::Vanilla(PoiType::Butcher),
            crate::mobs::villager::profession_table()
        ));
        mob.extra.profession = super::super::villager::ProfessionState::from_index(11);
        assert!(!poi_matches(
            &mob,
            PoiFilter::Held,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        assert!(!poi_matches(
            &mob,
            PoiFilter::Acquirable,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        mob.extra.profession = super::super::villager::ProfessionState::from_index(20);
        assert!(!poi_matches(
            &mob,
            PoiFilter::Held,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        assert!(!poi_matches(
            &mob,
            PoiFilter::Acquirable,
            Poi::Vanilla(PoiType::Farmer),
            crate::mobs::villager::profession_table()
        ));
        assert_eq!(Poi::Vanilla(PoiType::Farmer).max_tickets(), 1);
        assert_eq!(Poi::Vanilla(PoiType::Meeting).max_tickets(), 32);
        assert_eq!(Poi::Vanilla(PoiType::Meeting).valid_range(), 6);
    }

    #[test]
    #[ignore = "requires the vanilla bed POI oracle output"]
    fn vanilla_bed_poi_states() {
        let path = std::env::var("HORIZON_BED_POI_ORACLE").expect("oracle output path");
        let rows = std::fs::read_to_string(path).unwrap();
        assert_eq!(rows.lines().count(), 272);
        for row in rows.lines() {
            let fields: Vec<_> = row.split_whitespace().collect();
            let [name, part, expected] = fields[..] else {
                panic!("invalid oracle row")
            };
            let expected = expected == "true";
            let state = BlockState {
                name: name.into(),
                properties: [("part".into(), part.into())].into_iter().collect(),
            };
            assert_eq!(
                runtime_bed_poi(name, Some(part)).is_some(),
                expected,
                "{row}"
            );
            assert_eq!(
                horizon_world::poi::saved_poi(&state) == Some(PoiType::Home),
                expected,
                "{row}"
            );
        }
    }

    /// A block a mod added to `minecraft:home` (`extend_poi_types`) is the bed a
    /// villager's search finds, although vanilla gives hay bales no POI.
    #[test]
    fn a_block_a_mod_added_to_home_is_a_bed_to_a_villager() {
        let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") else {
            return;
        };
        assert!(crate::mobs::world::with_resource_test_world(
            std::path::Path::new(&root),
            &[],
            true,
            true,
            |world, registry| {
                let hay = registry.default_state("minecraft:hay_block").unwrap();
                if !world.chunks.contains_key(&(0, 0)) {
                    world.chunks.insert(
                        (0, 0),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                    );
                }
                world.set(0, 64, 0, hay).unwrap();
                world
                    .set(1, 64, 0, registry.default_state("minecraft:stone").unwrap())
                    .unwrap();
            },
            |w, _| {
                let hay_states = (0..w.registry.len())
                    .filter_map(|i| {
                        w.registry
                            .state(horizon_world::registry::BlockStateId(i as u32))
                    })
                    .filter(|state| state.name == "minecraft:hay_block")
                    .map(|state| horizon_world::poi::PoiExtension {
                        state: state.clone(),
                        poi: "minecraft:home".into(),
                    })
                    .collect::<Vec<_>>();
                assert_eq!(hay_states.len(), 3);
                let meeting_states = hay_states
                    .iter()
                    .cloned()
                    .map(|mut state| {
                        state.poi = "minecraft:meeting".into();
                        state
                    })
                    .collect();
                horizon_world::poi::with_extensions(hay_states, |refusals| {
                    assert_eq!(refusals, Vec::<String>::new());
                    assert_eq!(poi_at(w, 0, 64, 0), Some(Poi::Vanilla(PoiType::Home)));
                    assert_eq!(poi_at(w, 1, 64, 0), None);
                    let mob = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
                    assert!(poi_exists(&mob, w, [0, 64, 0], PoiFilter::Home));
                    assert!(!poi_exists(&mob, w, [0, 64, 0], PoiFilter::Meeting));
                    assert!(!poi_exists(&mob, w, [1, 64, 0], PoiFilter::Home));
                });
                horizon_world::poi::with_extensions(meeting_states, |refusals| {
                    assert!(refusals.is_empty());
                    assert_eq!(poi_at(w, 0, 64, 0), Some(Poi::Vanilla(PoiType::Meeting)));
                });
                horizon_world::poi::with_extensions(Vec::new(), |_| {
                    assert_eq!(poi_at(w, 0, 64, 0), None);
                });
            },
        ));
    }

    #[test]
    fn bed_heads_agree_between_runtime_and_saved_pois() {
        for (name, part, runtime, saved) in [
            ("minecraft:straw_bed", "head", false, false),
            ("minecraft:straw_bed", "foot", false, false),
            ("minecraft:red_bed", "head", true, true),
            ("minecraft:red_bed", "foot", false, false),
        ] {
            let state = BlockState {
                name: name.into(),
                properties: [("part".into(), part.into())].into_iter().collect(),
            };
            assert_eq!(runtime_bed_poi(name, Some(part)).is_some(), runtime);
            assert_eq!(horizon_world::poi::poi_type(&state).is_some(), saved);
        }
    }
}

#[cfg(test)]
#[path = "villager_trades_tests.rs"]
mod trades_tests;

#[cfg(test)]
mod reputation_witness_tests;

#[cfg(test)]
pub(super) mod test_world;
