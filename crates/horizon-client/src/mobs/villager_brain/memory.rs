// Included in villager_brain.rs: memory slots, trackers, walk targets, visible caches, and activities.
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
