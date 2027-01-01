//! Pieces of vanilla's `Brain` that species implemented as brains share:
//! memories that expire, behaviour durations, walk targets,
//! `MoveToTargetSink`, and the melee cooldown of the behaviour Horizon runs as a
//! goal (`melee_attack`).
use super::{
    Mob, MobWorld, Who,
    goals::{Cx, MeleeAttack},
    path::Path,
    villager_brain::Tracker,
};
use horizon_core::{
    geometry::Vec3,
    random::{LevelRandom, RandomSource},
};

pub(super) fn block_of(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}

pub(super) fn same_path(a: Option<&Path>, b: Option<&Path>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.nodes == b.nodes && a.target == b.target,
        _ => false,
    }
}

pub(super) fn manhattan(a: [i32; 3], b: [i32; 3]) -> i32 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()
}

pub(super) fn dist_sqr(a: [i32; 3], b: [i32; 3]) -> i64 {
    let [x, y, z] = [0, 1, 2].map(|i| i64::from(a[i] - b[i]));
    x * x + y * y + z * z
}

/// Whether the block at `p` is a door mobs open (`MOB_INTERACTABLE_DOORS`), and
/// then whether it is open.
pub(super) fn door_open(w: &MobWorld, p: [i32; 3]) -> Option<bool> {
    let name = w.block_name(p[0], p[1], p[2]);
    let door = w
        .facts
        .get(w.world.block(p[0], p[1], p[2]))
        .has_class("DoorBlock");
    (door && w.has_tag("minecraft:mob_interactable_doors", name))
        .then(|| w.prop(p[0], p[1], p[2], "open") == Some("true"))
}

pub(super) fn who(w: Who) -> String {
    match w {
        Who::Player => "player".into(),
        Who::Mob(id) => format!("e{id}"),
    }
}

pub(super) fn pos(p: [i32; 3]) -> String {
    format!("{},{},{}", p[0], p[1], p[2])
}

pub(super) fn tracker(t: Tracker) -> String {
    match t {
        Tracker::Entity(e, _) => who(e),
        Tracker::Block(p) => pos(p),
        Tracker::Point(v) => pos(v.map(|c| c.floor() as i32)),
    }
}

/// A memory with an expiry (`Brain.setMemoryWithExpiry`): present for the
/// tick it was set and `ttl` more ticks. `Ttl::default()` is absent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ttl(i32);
impl Ttl {
    pub fn set(&mut self, ttl: i32) {
        self.0 = ttl + 1;
    }
    pub fn erase(&mut self) {
        self.0 = 0;
    }
    pub fn present(self) -> bool {
        self.0 > 0
    }
    /// `Brain.forgetOutdatedMemories`, once at the start of each tick.
    pub fn tick(&mut self) {
        if self.0 > 0 {
            self.0 -= 1;
        }
    }
}
/// `Behavior`'s bookkeeping in the brains ported behaviour for behaviour
/// (villager, animal, monster, warden): running, and until when.
#[derive(Clone, Copy, Debug)]
pub struct Timed {
    pub running: bool,
    pub end: i64,
    pub min: i32,
    pub max: i32,
}
impl Timed {
    pub fn new(min: i32, max: i32) -> Self {
        Self {
            running: false,
            end: 0,
            min,
            max,
        }
    }
    /// `Behavior.tryStart`'s duration draw from the level random, in Java's
    /// int arithmetic (made even when it cannot vary).
    pub fn begin(&mut self, lr: &mut LevelRandom, now: i64) {
        self.running = true;
        let bound = self.max.wrapping_add(1).wrapping_sub(self.min);
        let d = self.min.wrapping_add(lr.next_int_bound(bound).unwrap_or(0));
        self.end = now + i64::from(d);
    }
    /// `Behavior.timedOut`.
    pub fn timed_out(&self, now: i64) -> bool {
        now > self.end
    }
}
/// A key that orders as `f64::total_cmp` does, and compares as one integer.
fn total_order(v: f64) -> u64 {
    let bits = v.to_bits();
    if v.is_sign_negative() {
        !bits
    } else {
        bits | 1 << 63
    }
}
/// A living entity met by a scan: its distance's [`total_order`], its place in the scan, who.
type Met = (u64, u32, Who);
thread_local! {
    static PAIRS_POOL: std::cell::RefCell<Vec<Vec<Met>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}
fn take_pairs() -> Vec<Met> {
    let mut buf = PAIRS_POOL.with(|pool| {
        pool.try_borrow_mut()
            .ok()
            .and_then(|mut p| p.pop())
            .unwrap_or_default()
    });
    buf.clear();
    buf
}
fn give_pairs(mut buf: Vec<Met>) {
    buf.clear();
    if buf.capacity() > 4096 {
        return;
    }
    PAIRS_POOL.with(|pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < 8
        {
            pool.push(buf);
        }
    });
}
/// [`living_near`] into a reused buffer (its capacity survives the scan):
/// the same entities, in the same nearest-first (stable) order.
pub fn living_near_into(m: &Mob, w: &MobWorld, out: &mut Vec<Who>) {
    let r = m.attrs.follow_range;
    let area = m.bounds().inflate(Vec3::new(r, r, r));
    // By distance, then in the order they were met.
    let mut found = take_pairs();
    let mut met = 0;
    let mut meet = |who, distance: f64| {
        found.push((total_order(distance), met, who));
        met += 1;
    };
    for o in w.others_near(area) {
        if o.id != m.id && o.alive && o.bounds.intersects(area) {
            meet(Who::Mob(o.id), m.distance_sqr(o.position));
        }
    }
    if let Some(p) = w.selected_player()
        && p.alive
        && p.bounds.intersects(area)
    {
        meet(Who::Player, m.distance_sqr(p.position));
    }
    found.sort_unstable_by_key(|&(distance, met, _)| (distance, met));
    out.clear();
    out.extend(found.iter().map(|&(_, _, who)| who));
    give_pairs(found);
}
/// `NearestLivingEntitySensor`'s scan: the living entities (the player
/// among them) whose boxes meet the follow range around `m`, nearest first.
pub fn living_near(m: &Mob, w: &MobWorld) -> Vec<Who> {
    let mut out = Vec::new();
    living_near_into(m, w, &mut out);
    out
}
/// The brain's `MeleeAttack.create(cooldown)` for a mob whose cooldown never
/// varies, as the goal that stands in for that behaviour has to run it:
/// `MeleeAttack` arms `ATTACK_COOLING_DOWN` with the cooldown and
/// `MemorySlot.tick` erases it a tick after it reaches zero, so vanilla's hits
/// come `cooldown + 1` ticks apart. A goal (`MeleeAttackGoal`) counts its own
/// cooldown down before it tests it, so it has to wait `cooldown + 1`.
pub fn melee_attack(cooldown: i32) -> MeleeAttack {
    MeleeAttack::new(1.0, true).interval(cooldown + 1)
}
/// `MeleeAttack.create(adult)` and `create(baby)` (`Hoglin`, `Zoglin`):
/// [`melee_attack`] for a mob whose cooldown depends on its age.
pub fn melee_attack_by_age(adult: i32, baby: i32) -> MeleeAttack {
    MeleeAttack::new(1.0, true).intervals(adult + 1, baby + 1)
}
/// A random duration in `min..=max` (`Behavior`'s end time).
pub fn duration(m: &mut Mob, min: i32, max: i32) -> i32 {
    if max <= min {
        return min;
    }
    min + m.random.next_int_bound(max - min + 1).unwrap_or(0)
}
/// `WalkTarget`: where to go, how fast and how close counts as there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WalkTarget {
    pub pos: [i32; 3],
    pub speed: f64,
    pub close: i32,
}
impl WalkTarget {
    pub fn new(pos: [i32; 3], speed: f64, close: i32) -> Self {
        Self { pos, speed, close }
    }
    /// `MoveToTargetSink.reachedTarget`: Manhattan distance of blocks.
    pub fn reached(&self, m: &Mob) -> bool {
        let here = [
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        ];
        let d = (self.pos[0] - here[0]).abs()
            + (self.pos[1] - here[1]).abs()
            + (self.pos[2] - here[2]).abs();
        d <= self.close
    }
}
/// `MoveToTargetSink(min, max)`: walks to the walk target and gives up on it
/// after a random time.
#[derive(Clone, Debug)]
pub struct Sink {
    min: i32,
    max: i32,
    until: Option<i32>,
}
impl Sink {
    pub fn new(min: i32, max: i32) -> Self {
        Self {
            min,
            max,
            until: None,
        }
    }
    pub fn running(&self) -> bool {
        self.until.is_some()
    }
    /// `stop`: forget the walk target and the path.
    pub fn stop(&mut self, m: &mut Mob, walk: &mut Option<WalkTarget>) {
        if self.until.take().is_some() {
            m.nav_stop();
        }
        *walk = None;
    }
    /// One tick of `checkExtraStartConditions`, `canStillUse`, `tick` and
    /// `stop` for the walk target.
    pub fn tick(&mut self, m: &mut Mob, cx: &mut Cx, walk: &mut Option<WalkTarget>) {
        let now = m.age as i32;
        if let Some(until) = self.until {
            let still = !m.ai.nav.is_done() && walk.is_some_and(|w| !w.reached(m));
            if now > until || !still {
                self.stop(m, walk);
            }
            return;
        }
        let Some(target) = *walk else { return };
        if target.reached(m) {
            *walk = None;
            return;
        }
        let at = [
            f64::from(target.pos[0]) + 0.5,
            f64::from(target.pos[1]),
            f64::from(target.pos[2]) + 0.5,
        ];
        let mut moving = m.nav_move_to(cx.w, at, target.speed);
        if !moving {
            // A partial step toward it (`DefaultRandomPos.getPosTowards`).
            moving = m
                .default_random_pos_towards(cx.w, 10, 7, at, std::f64::consts::FRAC_PI_2)
                .is_some_and(|p| m.nav_move_to(cx.w, p, target.speed));
        }
        if moving {
            self.until = Some(now + duration(m, self.min, self.max));
        } else {
            *walk = None;
        }
    }
}
use horizon_core::nbt::{Compound, Tag};

/// `finalizeSpawn`'s memories (`m.extra.memories`) as `Brain.Packed` writes
/// them: a `Unit` empty compound, a boolean, an integer, or a global position
/// for `home`, with the remaining TTL when it is finite.
pub fn put_brain(map: &mut Compound, m: &Mob, dimension: &str) {
    if m.extra.memories.is_empty() {
        return;
    }
    let mut memories = match map.get(&"Brain".into()).and_then(|b| b.get("memories")) {
        Some(Tag::Compound(c)) => c.clone(),
        _ => Compound::new(),
    };
    for &(name, value, ttl) in &m.extra.memories {
        let value = match name {
            "hunted_recently" => Tag::Byte(value as i8),
            // `Unit` memories save an empty compound.
            "is_pregnant" => Tag::Compound(Compound::new()),
            "home" => match m.extra.home {
                Some(p) => Tag::compound([
                    ("dimension", Tag::String(dimension.into())),
                    ("pos", Tag::IntArray(p.to_vec())),
                ]),
                None => continue,
            },
            _ => Tag::Int(value as i32),
        };
        let mut memory = vec![("value", value)];
        if ttl != i64::MAX {
            memory.push(("ttl", Tag::Long(ttl)));
        }
        memories.insert(
            format!("minecraft:{name}").as_str().into(),
            Tag::compound(memory),
        );
    }
    map.insert(
        "Brain".into(),
        Tag::compound([("memories", Tag::Compound(memories))]),
    );
}

/// `Frog`'s brain memory `IS_PREGNANT`, which `Brain.Packed` writes beside the
/// other memories and `mob_from_nbt` reads back into the frog's memories. The
/// memory is a `Unit`: its value is an empty compound, with no TTL.
pub fn write_frog(m: &Mob, map: &mut Compound) {
    let brain = map
        .entry("Brain".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(brain, Tag::Compound(_)) {
        *brain = Tag::Compound(Compound::new());
    }
    let Tag::Compound(brain) = brain else { return };
    let memories = brain
        .entry("memories".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(memories, Tag::Compound(_)) {
        *memories = Tag::Compound(Compound::new());
    }
    let Tag::Compound(memories) = memories else {
        return;
    };
    if super::frog::is_pregnant(m) {
        memories.insert(
            "minecraft:is_pregnant".into(),
            Tag::compound([("value", Tag::Compound(Compound::new()))]),
        );
    } else {
        memories.remove(&"minecraft:is_pregnant".into());
    }
}

#[cfg(test)]
#[path = "melee_cooldown_tests.rs"]
mod melee_cooldown_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_lasts_its_expiry_and_the_tick_it_was_set() {
        let mut t = Ttl::default();
        assert!(!t.present());
        t.set(2);
        let mut ticks = 0;
        while t.present() {
            ticks += 1;
            t.tick();
        }
        assert_eq!(ticks, 3);
    }
}

#[cfg(test)]
mod door_tests {
    use super::*;
    use crate::mobs::villager_brain::test_world::Fixture;
    use std::collections::{HashMap, HashSet};

    /// A mob opens a `DoorBlock` in `#mob_interactable_doors`, whatever its id says.
    #[test]
    fn a_door_is_known_by_its_class_and_tag_not_its_id() {
        let mut fx = Fixture::new();
        fx.set(0, 64, 0, "minecraft:lectern");
        for (name, classes, tagged, door) in [
            ("demo:saloon_gate", &["DoorBlock"][..], true, true),
            ("demo:saloon_gate", &["DoorBlock"], false, false),
            ("demo:painted_door", &[], true, false),
        ] {
            let facts = fx.facts_as("minecraft:lectern", name, classes);
            let doors = tagged.then(|| name.to_owned());
            let tags = HashMap::from([(
                "minecraft:mob_interactable_doors".to_owned(),
                HashSet::from_iter(doors),
            )]);
            let mut w = fx.mob_world(&[], 0, 0);
            w.facts = &facts;
            w.block_tags = &tags;
            let open = door_open(&w, [0, 64, 0]);
            assert_eq!(open, door.then_some(false), "{name}, tagged: {tagged}");
        }
    }
}

#[cfg(test)]
mod total_order_tests {
    /// The integer key sorts distances as `f64::total_cmp` does.
    #[test]
    fn a_distance_key_orders_as_the_distance_does() {
        let values = [
            f64::NEG_INFINITY,
            -2.5,
            -0.0,
            0.0,
            1e-300,
            2.5,
            1e300,
            f64::INFINITY,
            f64::NAN,
        ];
        for a in values {
            for b in values {
                assert_eq!(
                    super::total_order(a).cmp(&super::total_order(b)),
                    a.total_cmp(&b)
                );
            }
        }
    }
}
