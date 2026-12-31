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
mod danger;
mod movement;
mod reputation;
mod rest;
mod restock;
mod sites;
mod social;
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

use horizon_world::poi::{PoiIdentity as Poi, PoiType};

#[path = "villager_secondary.rs"]
mod secondary;
use secondary::sense_secondary;

#[path = "villager_jobs.rs"]
mod profession_jobs;
use profession_jobs::*;
pub use profession_jobs::{apply_yield_job_site, poi_at, poi_of_state};

include!("villager_brain/memory.rs");
include!("villager_brain/sensors.rs");
include!("villager_brain/poi.rs");
include!("villager_brain/behaviors.rs");
include!("villager_brain/helpers.rs");
include!("villager_brain/packages.rs");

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
                super::villager::put_container_slot(&mut e.inventory, slot, None);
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

include!("villager_brain/hostile_sensor.rs");

#[cfg(test)]
#[path = "villager_farming_tests.rs"]
mod farming_tests;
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
