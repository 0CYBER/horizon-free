//! Villagers (`Villager`): professions, sleeping, the unhappy head shake,
//! food, gossip and the raid state. Their AI is the brain in
//! `villager_brain`.
use super::{
    Mob, MobEvent, MobWorld, Species,
    anim::{Poses, State},
};
use crate::items::{ItemStack, Items};
use horizon_core::geometry::Aabb;
use horizon_core::geometry::trig::Mth;
use horizon_core::random::RandomSource;
use std::f32::consts::PI;

// Villager state: `variant` type, `profession` identity (index into
// the frozen profession table), `villager_level` level, `home` the claimed job site,
// `bed` and `meeting` the claimed bed head and bell, `ints[0]` the unhappy
// counter, `ints[1]` the bed's facing while asleep (1 north, 2 south,
// 3 west, 4 east), `trade` the offers, experience and restocks.

pub const NONE: u8 = 0;
pub const NITWIT: u8 = 11;

#[path = "villager_professions.rs"]
pub mod professions;

pub use professions::{Profession, ResolvedProfessions};
#[path = "villager_identity.rs"]
mod identity;
pub use identity::profession_id;
pub use identity::reported_profession;
pub(crate) use identity::{command_name, seen_profession_name};

/// The frozen vanilla-only generation shared by the existing context-free consumers.
pub fn profession_table() -> &'static ResolvedProfessions {
    static TABLE: std::sync::OnceLock<ResolvedProfessions> = std::sync::OnceLock::new();
    TABLE.get_or_init(ResolvedProfessions::vanilla)
}

/// Existing u8 adapter; invalid values retain the historic wrapping behavior.
pub fn profession(index: u8) -> &'static Profession {
    profession_table().get(index)
}

/// A vanilla profession or an unresolved saved resource identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ProfessionState {
    #[default]
    None,
    Vanilla(u8),
    Unresolved(String),
    Registered {
        id: std::sync::Arc<str>,
        slot: u16,
    },
}

impl ProfessionState {
    pub fn from_index(index: u8) -> Self {
        if index == NONE {
            Self::None
        } else {
            Self::Vanilla(index)
        }
    }

    pub fn from_id(id: &str) -> Self {
        let vanilla = id
            .strip_prefix("minecraft:")
            .or_else(|| (!id.contains(':')).then_some(id));
        vanilla
            .and_then(profession_index)
            .map_or_else(|| Self::Unresolved(id.into()), Self::from_index)
    }

    pub fn index(&self) -> Option<u8> {
        match self {
            Self::None => Some(NONE),
            Self::Vanilla(index) => Some(*index),
            Self::Unresolved(_) | Self::Registered { .. } => None,
        }
    }

    pub fn id(&self) -> String {
        match self {
            Self::None => "minecraft:none".into(),
            Self::Vanilla(index) => format!("minecraft:{}", profession(*index).id.as_str()),
            Self::Unresolved(id) => id.clone(),
            Self::Registered { id, .. } => id.to_string(),
        }
    }
}

/// Finds the existing storage index for a bare profession name.
pub fn profession_index(name: &str) -> Option<u8> {
    profession_table().find(name)
}

pub fn register(m: &mut Mob) {
    if m.extra.villager_level == 0 {
        m.extra.villager_level = 1;
    }
    // Villager's constructor: its brain does everything, it has no goals.
    m.ai.nav.can_open_doors = true;
    m.ai.nav.can_float = true;
    m.set_required_path_length(48.0);
}

/// `LivingEntity.addParticlesAroundSelf`: five particles about the body.
pub fn particles_around(m: &mut Mob, kind: &'static str, events: &mut Vec<MobEvent>) {
    let (w, h) = (f64::from(m.width()), f64::from(m.height()));
    for _ in 0..5 {
        let at = [
            m.position.x + w * (2.0 * m.random.next_double() - 1.0),
            m.position.y + h * m.random.next_double() + 1.0,
            m.position.z + w * (2.0 * m.random.next_double() - 1.0),
        ];
        events.push(MobEvent::Particles { kind, at, count: 0 });
    }
}
/// The `villager_activity` / `baby_villager_activity` timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Activity {
    Idle,
    Work,
    Play,
    Meet,
    Rest,
}
pub fn activity(m: &Mob, day_time: i64) -> Activity {
    activity_at(m.is_baby(), day_time)
}
pub fn activity_at(baby: bool, day_time: i64) -> Activity {
    let t = day_time.rem_euclid(24000);
    if baby {
        match t {
            10..3000 | 6000..10000 => Activity::Idle,
            3000..6000 | 10000..12000 => Activity::Play,
            _ => Activity::Rest,
        }
    } else {
        match t {
            10..2000 | 11000..12000 => Activity::Idle,
            2000..9000 => Activity::Work,
            9000..11000 => Activity::Meet,
            _ => Activity::Rest,
        }
    }
}
pub fn sleeping(m: &Mob) -> bool {
    matches!(m.species(), Species::Villager | Species::WanderingTrader) && m.extra.ints[1] != 0
}
/// `LivingEntity.startSleeping`: lie in the bed (`setPosToBed`), whose
/// head becomes `occupied`.
pub fn start_sleeping(m: &mut Mob, p: [i32; 3], w: &MobWorld, events: &mut Vec<MobEvent>) -> bool {
    if w.prop(p[0], p[1], p[2], "occupied") == Some("true") {
        return false;
    }
    m.extra.ints[1] = bed_facing_code(w.prop(p[0], p[1], p[2], "facing"));
    m.nav_stop();
    let e = ext_mut(m);
    e.last_slept = Some(w.game_time);
    e.sleeping_pos = Some(p);
    events.push(MobEvent::BedOccupied {
        pos: p,
        occupied: true,
    });
    m.velocity = horizon_core::geometry::Vec3::ZERO;
    super::living::teleports::set_pos_with(
        m,
        crate::bed_geometry::pos_to_bed(p, 0.5625),
        w.section_writer.clone(),
    );
    true
}
/// `LivingEntity.baseTick`: first-tick `setPosToBed` for a loaded sleeper.
/// Reuse normal sleep positioning without its motion, memory or bed events.
pub(super) fn refresh_sleeping_position(m: &mut Mob, w: &MobWorld) {
    if let Some(position) = sleeping_pos(m).and_then(|p| w.sleeping_position(p)) {
        super::living::teleports::set_pos_with(m, position, w.section_writer.clone());
    }
}
/// Whether the block at `p` is an `AbstractBedBlock`: what a sleeper lies in, whatever its id.
pub(super) fn is_bed(w: &MobWorld, p: [i32; 3]) -> bool {
    is_bed_state(w, w.world.block(p[0], p[1], p[2]))
}
fn is_bed_state(w: &MobWorld, state: horizon_world::registry::BlockStateId) -> bool {
    w.facts.get(state).has_class("AbstractBedBlock")
}
/// `LivingEntity.stopSleeping`: the bed is no longer `occupied`, and the
/// sleeper stands at `AbstractBedBlock.findStandUpPosition` for its yaw,
/// else 0.1 above the block over the bed.
pub fn stop_sleeping(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    m.extra.ints[1] = 0;
    let bed = m
        .extra
        .villager
        .as_deref_mut()
        .and_then(|e| e.sleeping_pos.take());
    let Some(p) = bed else { return };
    if !is_bed(w, p) {
        return;
    }
    events.push(MobEvent::BedOccupied {
        pos: p,
        occupied: false,
    });
    let level = crate::stand_up::StandUpLevel {
        world: w.world,
        registry: w.registry,
        facts: w.facts,
        collision: w.collision,
        block_tags: w.block_tags,
        border: w.border,
    };
    let forward = crate::stand_up::bed_forward(w.prop(p[0], p[1], p[2], "facing"));
    let stand = level
        .bed_stand_up(crate::stand_up::StandUpType::VILLAGER, p, forward, m.yaw)
        .unwrap_or_else(|| crate::stand_up::stand_up_fallback(p));
    set_wake_pose(m, p, stand, w.section_writer.clone());
}
/// Rotation part of `LivingEntity.stopSleeping`, after choosing where to stand.
fn set_wake_pose(
    m: &mut Mob,
    bed: [i32; 3],
    stand: horizon_core::geometry::Vec3,
    observer: Option<super::living::section_writes::Observer>,
) {
    use horizon_core::geometry::{Vec3, trig};
    let d = Vec3::new(
        f64::from(bed[0]) + 0.5,
        f64::from(bed[1]),
        f64::from(bed[2]) + 0.5,
    )
    .subtract(stand)
    .normalize();
    let mut yaw = (trig::atan2(d.z, d.x) * f64::from(trig::RAD_TO_DEG) - 90.0) % 360.0;
    if yaw >= 180.0 {
        yaw -= 360.0;
    }
    if yaw < -180.0 {
        yaw += 360.0;
    }
    super::living::teleports::set_pos_with(m, stand, observer);
    m.yaw = yaw as f32;
    m.head_pitch = 0.0;
}
/// `LivingEntity.getSleepingPos`: the bed head a sleeper lies in.
pub fn sleeping_pos(m: &Mob) -> Option<[i32; 3]> {
    ext(m).and_then(|e| e.sleeping_pos).filter(|_| sleeping(m))
}
/// `LivingEntityRenderer.sleepDirectionToRotation` and the bed's direction
/// (the body is shifted back from the pillow by the standing eye height).
/// A bed's `facing` as `sleep_pose` keeps it in `ints[1]`: never 0, which is
/// awake. 5 is a sleeping position with no bed at it, whose
/// `getBedOrientation` is null.
pub fn bed_facing_code(facing: Option<&str>) -> i32 {
    match facing {
        Some("north") => 1,
        Some("south") => 2,
        Some("west") => 3,
        Some("east") => 4,
        _ => 5,
    }
}
/// `LivingEntity.getBedOrientation`: the way the bed it sleeps in faces, as `sleep_pose` keeps it.
pub fn bed_orientation(m: &Mob) -> Option<mod_api::Direction> {
    Some(match m.extra.ints[1] {
        1 => mod_api::Direction::North,
        2 => mod_api::Direction::South,
        3 => mod_api::Direction::West,
        4 => mod_api::Direction::East,
        _ => return None,
    })
}
pub fn sleep_pose(m: &Mob) -> Option<(f32, [f32; 2])> {
    Some(match m.extra.ints[1] {
        1 => (270.0, [0.0, -1.0]),
        2 => (90.0, [0.0, 1.0]),
        3 => (0.0, [-1.0, 0.0]),
        4 => (180.0, [1.0, 0.0]),
        _ => return None,
    })
}
/// `Villager.tick` after `super.tick()`, with or without AI: the unhappy
/// counter counts down and the gossip decays once a day.
pub fn tick(m: &mut Mob, now: i64) {
    if m.extra.ints[0] > 0 {
        m.extra.ints[0] -= 1;
    }
    ext_mut(m).maybe_decay(now);
}
/// A hurt sleeper wakes up (`LivingEntity.hurtServer`; the `checkBedExists`
/// wake runs earlier in `LivingEntity.tick`, for AI-less mobs too), and lies
/// the way its bed faces (`getBedOrientation`). The brain does the rest.
#[horizon_mod_api_macros::replaceable]
pub fn ai_step(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if sleeping(m) {
        let bed = sleeping_pos(m).filter(|p| is_bed(w, *p));
        if let Some(p) = bed {
            m.extra.ints[1] = bed_facing_code(w.prop(p[0], p[1], p[2], "facing"));
        }
        if m.hurt_time > 0 {
            stop_sleeping(m, w, events);
            super::villager_brain::woken(m, w.game_time);
        }
    }
}
/// `Villager.setUnhappy`: shake the head for two seconds and say no.
pub fn set_unhappy(m: &mut Mob, events: &mut Vec<MobEvent>) {
    m.extra.ints[0] = 40;
    let sound = if m.species() == Species::WanderingTrader {
        "entity.wandering_trader.no"
    } else {
        "entity.villager.no"
    };
    // Mob.makeSound: the sound volume and the voice pitch (babies ~1.5).
    m.voice(sound, events);
}
/// `VillagerModel.setupAnim`.
pub fn anim(m: &Mob, s: &State, p: &mut Poses) {
    let awake = !sleeping(m);
    p.yrot("head", if awake { s.y_rot.to_radians() } else { 0.0 });
    p.xrot("head", if awake { s.x_rot.to_radians() } else { 0.0 });
    if m.extra.ints[0] > 0 {
        p.zrot("head", 0.3 * (0.45 * s.age).msin());
        p.xrot("head", 0.4);
    } else {
        p.zrot("head", 0.0);
    }
    let leg = (s.pos * 0.6662).mcos() * 1.4 * s.speed * 0.5;
    p.xrot("right_leg", leg);
    p.xrot(
        "left_leg",
        (s.pos * 0.6662 + PI).mcos() * 1.4 * s.speed * 0.5,
    );
    p.yrot("right_leg", 0.0);
    p.yrot("left_leg", 0.0);
}

// ---- Raids: the raid activities and the gift for a hero.

/// No raid where the villager stands (`ServerLevel.getRaidAt` is null).
pub const RAID_NONE: u8 = 0;
/// A raid is near, before or between its waves.
pub const PRE_RAID: u8 = 1;
/// A raid is near and a wave is on.
pub const RAID: u8 = 2;
/// The raid there was won: the villagers celebrate.
pub const RAID_VICTORY: u8 = 3;
/// The raid there was lost (still found by `getRaidAt` until it stops).
pub const RAID_LOSS: u8 = 4;

/// Villager state beyond `Extra`'s scratch fields.
#[derive(Clone, Debug, Default)]
pub struct Ext {
    /// POI records removed while their positions were still remembered. A new
    /// record at the same position starts with all its tickets available.
    pub released_pois: Vec<[i32; 3]>,
    /// The raid `getRaidAt` finds where the villager stands (`RAID_NONE`
    /// ... `RAID_LOSS`), set by the game every tick.
    pub raid: u8,
    /// That raid has spawned a wave and is not between waves
    /// (`hasFirstWaveSpawned && !isBetweenWaves`).
    pub raid_wave: bool,
    /// What the villager remembers of players (`gossips`).
    pub gossips: crate::gossip::Gossips,
    /// `Villager.lastTradedPlayer`: the most recent trader, consumed by the
    /// next customServerAiStep. This is runtime state, not saved gossip.
    pub last_traded_player: Option<[i32; 4]>,
    pub last_gossip_time: i64,
    pub last_gossip_decay: i64,
    /// `foodLevel`: eaten but not yet digested, in food points.
    pub food_level: i32,
    /// The eight-slot inventory (`InventoryCarrier`), kept as [`put_container_slot`] leaves it.
    pub inventory: Vec<ItemStack>,
    /// `LAST_SLEPT` memory.
    pub last_slept: Option<i64>,
    /// `LivingEntity.getSleepingPos`: the bed head it lies in, saved as
    /// `sleeping_pos`.
    pub sleeping_pos: Option<[i32; 3]>,
    /// `GOLEM_DETECTED_RECENTLY` expires at this game time.
    pub golem_until: i64,
    /// Pending attackers from accepted hits (`Villager.setLastHurtByMob`),
    /// drained in order by `villager_reputation_tick`. The option is the
    /// hitting player's UUID, stamped by the game when the hit lands (the
    /// engine's `Who::Player` carries no identity); mob hits leave it unset
    /// and resolve through the mob's own UUID.
    pub pending_hurt_by: Vec<(super::Who, Option<[i32; 4]>)>,
    /// A zombie villager's cure under way.
    pub cure: Option<super::zombie_villager::Cure>,
    /// `CanContinueSleepingEvent.mayContinueSleeping`, set by the game before the tick
    /// when a native mod may overwrite the bed check; empty means vanilla's.
    pub may_continue_sleeping: Option<bool>,
    /// `Villager.DATA_VILLAGER_DATA_FINALIZED` / `ZombieVillager.villagerDataFinalized`:
    /// false until `finalizeVillagerType` runs or a save carries
    /// `VillagerDataFinalized: 1b` or `VillagerData`.
    pub data_finalized: bool,
    /// The villager's brain, built at its first tick.
    pub brain: Option<Box<super::villager_brain::Brain>>,
    /// Saved memories awaiting the first brain initialization.
    pub saved_memories: Option<Box<super::villager_brain::Memories>>,
    /// Dimensions of the `GlobalPos` memories, in the order home, job_site,
    /// meeting_point, potential_job_site (`GlobalPos.CODEC` saves the
    /// dimension with the position): `None` is the overworld these memories
    /// are made in.
    pub memory_dimensions: [Option<&'static str>; 4],
    /// `[entities] villager_lobotomize`: whether the last check found the villager stuck
    /// (`villager_lobotomy`). Not saved; `None` until the first check.
    pub lobotomized: Option<bool>,
    /// `[entities] villager_lobotomize`: cached next recheck/restock timestamps
    /// (`villager_lobotomy`). Not saved; `None` until the first check.
    pub lobotomy: Option<lobotomy::State>,
}
pub mod lobotomy;
pub fn ext(m: &Mob) -> Option<&Ext> {
    m.extra.villager.as_deref()
}
pub fn ext_mut(m: &mut Mob) -> &mut Ext {
    m.extra.villager.get_or_insert_default()
}
/// Slot of a `GlobalPos` memory in `Ext::memory_dimensions`.
fn memory_dimension_slot(key: &str) -> Option<usize> {
    match key {
        "minecraft:home" => Some(0),
        "minecraft:job_site" => Some(1),
        "minecraft:meeting_point" => Some(2),
        "minecraft:potential_job_site" => Some(3),
        _ => None,
    }
}
/// The dimension a `GlobalPos` memory was loaded or made with: the saved
/// one, else the overworld (`GlobalPos.of(level.dimension(), pos)` for a
/// memory made here, which is in the overworld unless a save said otherwise).
pub fn memory_dimension(m: &Mob, key: &str) -> &'static str {
    memory_dimension_slot(key)
        .and_then(|i| ext(m).and_then(|e| e.memory_dimensions[i]))
        .unwrap_or("minecraft:overworld")
}
/// Record the dimension of a `GlobalPos` memory read or carried over.
pub fn set_memory_dimension(m: &mut Mob, key: &str, dimension: &'static str) {
    if let Some(i) = memory_dimension_slot(key) {
        ext_mut(m).memory_dimensions[i] = Some(dimension);
    }
}
/// Forget a `GlobalPos` memory's dimension: one cleared or remade here is
/// in the overworld, not the dimension it was loaded with.
pub fn clear_memory_dimension(m: &mut Mob, key: &str) {
    if let Some(i) = memory_dimension_slot(key) {
        ext_mut(m).memory_dimensions[i] = None;
    }
}
/// The raid where the villager stands (`RAID_NONE` ... `RAID_LOSS`).
pub fn raid_status(m: &Mob) -> u8 {
    ext(m).map_or(RAID_NONE, |e| e.raid)
}
/// `ServerLevel.getRaidAt(blockPosition)` is a raid.
pub fn raid_nearby(m: &Mob) -> bool {
    ext(m).is_some_and(|e| e.raid != RAID_NONE)
}
/// `ResetRaidStatus`: no raid, a stopped one or a lost one.
pub fn raid_over_or_lost(m: &Mob) -> bool {
    matches!(raid_status(m), RAID_NONE | RAID_LOSS)
}
/// `SetRaidStatus`: `Some(true)` while a wave is on
/// (`hasFirstWaveSpawned && !isBetweenWaves`), `Some(false)` otherwise.
pub fn raid_state(m: &Mob) -> Option<bool> {
    let e = ext(m)?;
    (e.raid != RAID_NONE).then_some(e.raid_wave)
}
/// `Villager.getVillagerXp`.
pub fn xp(m: &Mob) -> i32 {
    m.extra.trade.as_ref().map_or(0, |t| t.xp)
}
/// `Villager.setVillagerData(withProfession)`: a new profession forgets the
/// offers (`offers = null`), so the next `getOffers` rolls the new
/// profession's trades.
/// An index outside the owning load is refused.
pub fn set_profession(m: &mut Mob, table: &ResolvedProfessions, index: usize) -> bool {
    let Some(state) = table.state(index) else {
        return false;
    };
    if m.extra.profession != state {
        m.extra.profession = state;
        if let Some(trade) = m.extra.trade.as_mut() {
            trade.offers.clear();
            trade.unset = true;
        }
    }
    true
}

/// `VillagerProfession.workSound`.
pub fn work_sound(index: u8) -> Option<&'static str> {
    Some(match profession(index).id.as_str() {
        "armorer" => "entity.villager.work_armorer",
        "butcher" => "entity.villager.work_butcher",
        "cartographer" => "entity.villager.work_cartographer",
        "cleric" => "entity.villager.work_cleric",
        "farmer" => "entity.villager.work_farmer",
        "fisherman" => "entity.villager.work_fisherman",
        "fletcher" => "entity.villager.work_fletcher",
        "leatherworker" => "entity.villager.work_leatherworker",
        "librarian" => "entity.villager.work_librarian",
        "mason" => "entity.villager.work_mason",
        "shepherd" => "entity.villager.work_shepherd",
        "toolsmith" => "entity.villager.work_toolsmith",
        "weaponsmith" => "entity.villager.work_weaponsmith",
        _ => return None,
    })
}
/// A `CropBlock` at `p`.
pub fn crop(w: &MobWorld, p: [i32; 3]) -> bool {
    crop_at(w.facts, w.world.block(p[0], p[1], p[2]))
}
/// A `CropBlock` state, for a caller holding the state's facts and id
/// instead of a `MobWorld` (the bonemeal repick at the grow tick).
pub fn crop_at(
    facts: &crate::blocks::BlockFacts,
    state: horizon_world::registry::BlockStateId,
) -> bool {
    facts.get(state).has_class("CropBlock")
}
/// `CropBlock.isMaxAge` for the block at `p`.
pub fn ripe_crop(w: &MobWorld, p: [i32; 3]) -> bool {
    ripe_at(w.facts, w.registry, w.world.block(p[0], p[1], p[2]))
}
/// `CropBlock.isMaxAge` for a state, as [`ripe_crop`] reads it through a
/// `MobWorld`'s registry.
pub fn ripe_at(
    facts: &crate::blocks::BlockFacts,
    registry: &horizon_world::registry::BlockRegistry,
    state: horizon_world::registry::BlockStateId,
) -> bool {
    let facts = facts.get(state);
    if !facts.has_class("CropBlock") {
        return false;
    }
    // The class chain survives content registration, including the two
    // getMaxAge overrides. PitcherCropBlock is not a CropBlock.
    let max = if facts.has_class("BeetrootBlock") {
        3
    } else if facts.has_class("TorchflowerCropBlock") {
        2
    } else {
        7
    };
    registry
        .state(state)
        .and_then(|s| s.properties.get("age"))
        .and_then(|age| age.parse::<i32>().ok())
        .is_some_and(|age| age >= max)
}

/// The gift loot table of a villager (`GiveGiftToHero.getLootTableToThrow`),
/// from `neoforge:raid_hero_gifts` where a pack gives it.
pub fn gift_table(m: &Mob, maps: &crate::neoforge_mob_maps::NeoForgeMobMaps) -> String {
    if m.is_baby() {
        return "minecraft:gameplay/hero_of_the_village/baby_gift".into();
    }
    let profession = profession(m.extra.profession.index().unwrap_or(0))
        .id
        .as_str();
    maps.hero_gift(&m.extra.profession.id()).unwrap_or_else(|| {
        let name = match profession {
            "none" | "nitwit" => "unemployed",
            other => other,
        };
        format!("minecraft:gameplay/hero_of_the_village/{name}_gift")
    })
}
// ---- Gossip, food, breeding and golems.

/// `VillagerFood` nutrition (`DataComponents.VILLAGER_FOOD`).
///
/// The value in `items`, the registry the villager lives with: a data pack's
/// or a mod's item with the component counts, as one with vanilla's four does;
/// an item the registry lacks feeds nothing.
pub fn food_points(items: &Items, item: &str) -> i32 {
    crate::gameplay_knobs::villager_food_points(items, item, items.villager_food(item).unwrap_or(0))
}
/// The farmer's `requestedItems` (`VillagerProfession.FARMER`). Food is picked
/// up and traded separately, through its villager food value.
pub fn farmer_items() -> &'static [&'static str] {
    &[
        "minecraft:wheat",
        "minecraft:wheat_seeds",
        "minecraft:beetroot_seeds",
        "minecraft:bone_meal",
    ]
}
/// A villager's `requestedItems` by profession.
pub fn requested_items<'a>(m: &Mob, table: &'a ResolvedProfessions) -> &'a [String] {
    table
        .state_index(&m.extra.profession)
        .and_then(|i| table.entry(i))
        .map_or(&[], |p| p.requested.as_slice())
}
pub fn is_farmer(m: &Mob) -> bool {
    profession(m.extra.profession.index().unwrap_or(0))
        .id
        .as_str()
        == "farmer"
}
/// `SimpleContainer(8)`: stacks the villager carries.
const INVENTORY_SLOTS: usize = 8;

/// How many slots a mob has from slot id 300 on: the `SimpleContainer` that
/// `AbstractVillager.getSlot`, `Piglin.getSlot` and `Pillager.getSlot` reach.
/// None for any other mob.
pub fn inventory_size(species: crate::mobs::Species) -> usize {
    use crate::mobs::Species;
    match species {
        Species::Villager | Species::WanderingTrader | Species::Piglin => INVENTORY_SLOTS,
        Species::Pillager => 5,
        _ => 0,
    }
}

/// The stack in slot `slot` of the inventory `inventory_size` counts, if any.
pub fn inventory_item(m: &Mob, slot: usize) -> Option<&ItemStack> {
    let inventory = if m.species() == crate::mobs::Species::Villager {
        &ext(m)?.inventory
    } else {
        &m.extra.inventory
    };
    inventory.get(slot).filter(|stack| stack.count > 0)
}

/// `SimpleContainer.setItem` on that inventory; false for a slot the mob does not have. The
/// caller limits the stack's size.
pub fn set_inventory_item(m: &mut Mob, slot: usize, stack: Option<ItemStack>) -> bool {
    if slot >= inventory_size(m.species()) {
        return false;
    }
    let inventory = if m.species() == crate::mobs::Species::Villager {
        &mut ext_mut(m).inventory
    } else {
        &mut m.extra.inventory
    };
    put_container_slot(inventory, slot, stack);
    true
}

/// Fills or empties one slot of a container held as its stacks in slot order. The stacks after
/// it stay in their slots: an empty slot between them is an empty stack, and none is kept at the end.
pub fn put_container_slot(inventory: &mut Vec<ItemStack>, slot: usize, stack: Option<ItemStack>) {
    let empty = || ItemStack::new("minecraft:air", 0);
    if inventory.len() <= slot {
        inventory.resize_with(slot + 1, empty);
    }
    inventory[slot] = stack.unwrap_or_else(empty);
    while inventory.last().is_some_and(|stack| stack.count == 0) {
        inventory.pop();
    }
}

/// A villager's or piglin's eight carried slots read again from its saved
/// `tag`, each stack taken in against the world's item `prototypes` before it
/// merges; other mobs are left as they are. A villager keeps them in its
/// [`Ext`], a piglin in the mob's own inventory.
pub(crate) fn reload_container(
    m: &mut Mob,
    tag: &horizon_core::nbt::Tag,
    prototypes: &crate::item_data::ItemPrototypes,
) {
    use crate::mobs::Species;
    if matches!(m.species(), Species::Villager | Species::Piglin)
        && let Some(horizon_core::nbt::Tag::List(items)) = tag.get("Inventory")
    {
        let inventory = load_container(m, items, INVENTORY_SLOTS, prototypes);
        if m.species() == Species::Villager {
            ext_mut(m).inventory = inventory;
        } else {
            m.extra.inventory = inventory;
        }
    }
}

/// `SimpleContainer.addItem` on a container of `slots` slots held as
/// [`put_container_slot`] leaves it: fill the stacks of the same item and
/// components below `max_stack`, then the free slots from the first one on;
/// the part that did not fit is returned.
pub fn add_to_container(
    inventory: &mut Vec<ItemStack>,
    mut stack: ItemStack,
    max_stack: u32,
    slots: usize,
) -> Option<ItemStack> {
    for s in inventory.iter_mut() {
        if stack.count > 0 && s.same_item_same_components(&stack) && s.count < max_stack {
            let n = (max_stack - s.count).min(stack.count);
            s.count += n;
            stack.count -= n;
        }
    }
    for slot in 0..slots {
        if stack.count == 0 {
            break;
        }
        if inventory.get(slot).is_some_and(|s| s.count > 0) {
            continue;
        }
        let n = stack.count.min(max_stack);
        let part = ItemStack {
            count: n,
            ..stack.clone()
        };
        put_container_slot(inventory, slot, Some(part));
        stack.count -= n;
    }
    (stack.count > 0).then_some(stack)
}

/// `SimpleContainer.canAddItem` on the same container: an empty slot, or a stack of the same
/// item and components below `max_stack`.
pub fn container_can_add(
    inventory: &[ItemStack],
    stack: &ItemStack,
    max_stack: u32,
    slots: usize,
) -> bool {
    inventory.len() < slots
        || inventory
            .iter()
            .any(|s| s.count == 0 || s.same_item_same_components(stack) && s.count < max_stack)
}

/// `SimpleContainer.storeAsItemList`: its stacks without the empty slots.
pub(crate) fn carried_nbt(inventory: &[ItemStack]) -> horizon_core::nbt::Tag {
    let stacks = inventory.iter().filter(|stack| stack.count > 0);
    horizon_core::nbt::Tag::List(stacks.map(crate::save::item_to_nbt).collect())
}

/// `SimpleContainer.fromItemList`: clear, then `addItem` each saved stack
/// at the type's limit for it; what does not fit is dropped. Each stack is
/// taken in against the world's item `prototypes` (`ItemStack.CODEC`,
/// `applyPatch`) before it merges.
pub(crate) fn load_container(
    m: &Mob,
    items: &[horizon_core::nbt::Tag],
    slots: usize,
    prototypes: &crate::item_data::ItemPrototypes,
) -> Vec<ItemStack> {
    let mut inventory = Vec::new();
    for mut stack in items.iter().filter_map(crate::save::item_from_nbt) {
        crate::item_data::clean_stack(&mut stack, prototypes);
        let max = m.kind.inventory_stack_limit(&stack);
        let _ = add_to_container(&mut inventory, stack, max, slots);
    }
    inventory
}

impl Ext {
    /// Stamp `uuid` onto the newest queued player hit that has no player yet:
    /// the hit that just landed, whose `Who::Player` the game has now named.
    /// Older queued hits keep the identities they were stamped with.
    pub fn stamp_pending_hurt_by_player(&mut self, uuid: [i32; 4]) {
        if let Some((_, stamped)) = self
            .pending_hurt_by
            .iter_mut()
            .rev()
            .find(|(who, uuid)| *who == super::Who::Player && uuid.is_none())
        {
            *stamped = Some(uuid);
        }
    }
    /// `countFoodPointsInInventory`, by the food values of `items`.
    pub fn food_in_inventory(&self, items: &Items) -> i32 {
        self.inventory
            .iter()
            .map(|s| food_points(items, &s.item) * s.count as i32)
            .sum()
    }
    /// `hasExcessFood` and `wantsMoreFood`.
    pub fn has_excess_food(&self, items: &Items) -> bool {
        self.food_in_inventory(items) >= 24
    }
    pub fn wants_more_food(&self, items: &Items) -> bool {
        self.food_in_inventory(items) < 12
    }
    fn hungry(&self) -> bool {
        self.food_level < 12
    }
    /// `Villager.eatAndDigestFood`: eat until full, then digest 12 points.
    pub fn eat_and_digest(&mut self, items: &Items) {
        if self.hungry() {
            let mut slot = 0;
            while slot < self.inventory.len() && self.hungry() {
                let points = food_points(items, &self.inventory[slot].item);
                if points > 0 {
                    while self.inventory[slot].count > 0 && self.hungry() {
                        self.food_level += points;
                        self.inventory[slot].count -= 1;
                    }
                    if self.inventory[slot].count == 0 {
                        put_container_slot(&mut self.inventory, slot, None);
                    }
                }
                slot += 1;
            }
        }
        self.food_level -= 12;
    }
    /// Whether the stack fits (`SimpleContainer.canAddItem`).
    pub fn can_add(&self, stack: &ItemStack, max_stack: u32) -> bool {
        container_can_add(&self.inventory, stack, max_stack, INVENTORY_SLOTS)
    }
    /// `SimpleContainer.addItem`: merge into stacks, then free slots; the
    /// part that did not fit is returned.
    pub fn add_item(&mut self, stack: ItemStack, max_stack: u32) -> Option<ItemStack> {
        add_to_container(&mut self.inventory, stack, max_stack, INVENTORY_SLOTS)
    }
    /// `SimpleContainer.removeItemType`: take up to `count` of the item from
    /// the first stacks that hold it.
    pub fn remove_item(&mut self, item: &str, mut count: u32) {
        let mut slot = 0;
        while slot < self.inventory.len() && count > 0 {
            let s = &mut self.inventory[slot];
            if &*s.item == item {
                let n = s.count.min(count);
                s.count -= n;
                count -= n;
                if s.count == 0 {
                    put_container_slot(&mut self.inventory, slot, None);
                }
            }
            slot += 1;
        }
    }
    pub fn count_item(&self, item: &str) -> u32 {
        self.inventory
            .iter()
            .filter(|s| &*s.item == item)
            .map(|s| s.count)
            .sum()
    }
    /// `TradeWithVillager.throwHalfStack`: the half of a big matching stack
    /// (or whatever is over 24) leaves the inventory.
    pub fn take_half_stack(
        &mut self,
        wanted: impl Fn(&ItemStack) -> bool,
        max_stack: impl Fn(&str) -> u32,
    ) -> Option<ItemStack> {
        for i in 0..self.inventory.len() {
            let s = &self.inventory[i];
            if s.count == 0 || !wanted(s) {
                continue;
            }
            let count = if s.count > max_stack(&s.item) / 2 {
                s.count / 2
            } else if s.count > 24 {
                s.count - 24
            } else {
                continue;
            };
            let taken = ItemStack { count, ..s.clone() };
            self.inventory[i].count -= count;
            if self.inventory[i].count == 0 {
                put_container_slot(&mut self.inventory, i, None);
            }
            return Some(taken);
        }
        None
    }
    /// `Villager.wantsToSpawnGolem`: slept within the last day and no golem
    /// seen lately.
    pub fn wants_golem(&self, now: i64) -> bool {
        self.last_slept.is_some_and(|t| now - t < 24000) && now >= self.golem_until
    }
    /// `maybeDecayGossip`: once a day.
    pub fn maybe_decay(&mut self, now: i64) {
        if self.last_gossip_decay == 0 {
            self.last_gossip_decay = now;
        } else if now >= self.last_gossip_decay + 24000 {
            self.gossips.decay();
            self.last_gossip_decay = now;
        }
    }
    /// `Villager.gossip` timing: hearing again waits 1200 ticks.
    pub fn can_gossip(&self, now: i64) -> bool {
        now < self.last_gossip_time || now >= self.last_gossip_time + 1200
    }
}
/// What a villager ticking later reads of another one this tick (vanilla
/// reads the other villager itself).
#[derive(Clone, Debug, Default)]
pub struct Seen {
    /// Visibility inputs for another villager's noncombat sensor.
    pub invisible: bool,
    pub crouching: bool,
    pub armor: [Option<std::sync::Arc<str>>; 4],
    /// The `mob_visibility` of what it wears.
    pub worn: super::visibility::Worn,
    pub gossips: crate::gossip::Gossips,
    pub last_gossip_time: i64,
    /// `countFoodPointsInInventory`.
    pub food_points: i32,
    /// The `INTERACTION_TARGET` memory (play tag's chases).
    pub interaction_target: Option<super::Who>,
    /// The `PATH` memory, when not done: its previous and next nodes.
    pub path_nodes: Option<(Option<[i32; 3]>, [i32; 3])>,
    /// `LAST_SLEPT` and whether `GOLEM_DETECTED_RECENTLY` is remembered.
    pub last_slept: Option<i64>,
    pub golem_detected: bool,
}
impl Seen {
    /// `LivingEntity.getVisibilityPercent`, for a targeting villager.
    pub fn visibility(&self) -> f64 {
        let mut value = if self.crouching { 0.8 } else { 1.0 };
        if self.invisible {
            let cover = self.armor.iter().filter(|i| i.is_some()).count() as f32 / 4.0;
            value *= 0.7 * f64::from(cover).max(0.1);
        }
        value *= super::visibility::worn_visibility(&self.worn, "minecraft:villager");
        value.clamp(0.0, 10.0)
    }
    /// `Villager.wantsToSpawnGolem`.
    pub fn wants_golem(&self, now: i64) -> bool {
        self.last_slept.is_some_and(|t| now - t < 24000) && !self.golem_detected
    }
    /// `Villager.wantsMoreFood`.
    pub fn wants_more_food(&self) -> bool {
        self.food_points < 12
    }
}
/// What other villagers see of `m`, its food counted by `items`.
pub fn seen(m: &Mob, items: &Items) -> Seen {
    let e = ext(m);
    let (interaction_target, path_nodes, golem_detected, last_slept) =
        super::villager_brain::seen_memories(m);
    Seen {
        invisible: m.is_invisible(),
        crouching: m.extra.crouching,
        armor: [
            horizon_items::equipment::FEET,
            horizon_items::equipment::LEGS,
            horizon_items::equipment::CHEST,
            horizon_items::equipment::HEAD,
        ]
        .map(|slot| m.extra.slot_stack(slot).map(|s| s.item.clone())),
        worn: super::visibility::worn(items, m.extra.equipment.iter().map(Option::as_ref)),
        gossips: e.map(|e| e.gossips.clone()).unwrap_or_default(),
        last_gossip_time: e.map_or(0, |e| e.last_gossip_time),
        food_points: e.map_or(0, |e| e.food_in_inventory(items)),
        interaction_target,
        path_nodes,
        last_slept: last_slept.or(e.and_then(|e| e.last_slept)),
        golem_detected,
    }
}
/// What `TradeWithVillager.tick` hands over: stacks tossed from the first
/// villager's hand (`from`, its eye height) toward the second (`to`), and
/// whether the gossip happened (`spawnGolemIfNeeded` follows).
pub struct Meeting {
    pub thrown: Vec<ItemStack>,
    pub from: horizon_core::geometry::Vec3,
    pub eye: f64,
    pub to: horizon_core::geometry::Vec3,
    pub gossiped: bool,
    /// How many gossips `GossipContainer.transferFrom` picked up.
    pub new_gossip: usize,
}
/// `TradeWithVillager.tick` for villagers `a` and `b` (indices into `mobs`):
/// `Villager.gossip` (at most once in 1200 ticks for both), then surplus
/// food and wanted wares taken out of `a`'s inventory. The food thrown is
/// what `stack.has(DataComponents.VILLAGER_FOOD)` accepts -- the component
/// present on the stack, at any nutrition, its own patch over the item's
/// default; the excess that allows it is still counted in food points.
pub fn meet(
    mobs: &mut crate::join_seq::JoinList<Mob>,
    a: usize,
    b: usize,
    now: i64,
    items: &Items,
    table: &ResolvedProfessions,
) -> Meeting {
    let max_stack = |item: &str| items.get(item).map_or(64, |i| i.max_stack);
    let ready = ext(&mobs[a]).is_none_or(|e| e.can_gossip(now))
        && ext(&mobs[b]).is_none_or(|e| e.can_gossip(now));
    let mut new_gossip = 0;
    if ready {
        let source = ext(&mobs[b]).map(|e| e.gossips.clone()).unwrap_or_default();
        let me = &mut mobs[a];
        let mut random = me.random.clone();
        let e = ext_mut(me);
        new_gossip = e.gossips.transfer_from(&source, &mut random, 10);
        e.last_gossip_time = now;
        me.random = random;
        ext_mut(&mut mobs[b]).last_gossip_time = now;
    }
    // Surplus food goes to a hungry neighbour (farmers hand it to anyone).
    let farmer = is_farmer(&mobs[a]);
    let wants_more = ext(&mobs[b]).is_none_or(|e| e.wants_more_food(items));
    let excess = ext(&mobs[a]).is_some_and(|e| e.has_excess_food(items));
    let mut thrown = Vec::new();
    if excess
        && (farmer || wants_more)
        && let Some(s) = ext_mut(&mut mobs[a]).take_half_stack(
            |s| s.carries_component(items.get(&s.item), "minecraft:villager_food"),
            max_stack,
        )
    {
        thrown.push(s);
    }
    // A farmer's wheat.
    if farmer
        && ext(&mobs[a]).is_some_and(|e| e.count_item("minecraft:wheat") > 32)
        && let Some(s) =
            ext_mut(&mut mobs[a]).take_half_stack(|s| &*s.item == "minecraft:wheat", max_stack)
    {
        thrown.push(s);
    }
    // Wares the neighbour's profession asks for and ours does not.
    let theirs = requested_items(&mobs[b], table);
    let mine = requested_items(&mobs[a], table);
    let wanted: Vec<&str> = theirs
        .iter()
        .filter(|item| !mine.contains(item))
        .map(String::as_str)
        .collect();
    if !wanted.is_empty()
        && let Some(s) =
            ext_mut(&mut mobs[a]).take_half_stack(|s| wanted.contains(&&*s.item), max_stack)
    {
        thrown.push(s);
    }
    Meeting {
        thrown,
        from: mobs[a].position,
        eye: mobs[a].eye_y(),
        to: mobs[b].position,
        gossiped: ready,
        new_gossip,
    }
}
/// `Villager.spawnGolemIfNeeded` up to the spawn: villager `i` wants a golem
/// and so do at least `needed` of the villagers whose boxes meet its own grown
/// by 10 blocks. Returns all of those villagers: once the golem stands, they
/// remember it ([`super::villager_brain::golem_detected`]).
pub fn golem_summoners(mobs: &[Mob], i: usize, now: i64, needed: usize) -> Option<Vec<usize>> {
    if !ext(&mobs[i]).is_some_and(|e| e.wants_golem(now)) {
        return None;
    }
    let area = mobs[i]
        .bounds()
        .inflate(horizon_core::geometry::Vec3::new(10.0, 10.0, 10.0));
    let near: Vec<usize> = mobs
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m.species() == Species::Villager && !m.removed && m.bounds().intersects(area)
        })
        .map(|(j, _)| j)
        .collect();
    let wanting = near
        .iter()
        .filter(|&&j| ext(&mobs[j]).is_some_and(|e| e.wants_golem(now)))
        .take(5)
        .count();
    (wanting >= needed).then_some(near)
}
/// `SpawnUtil.Strategy.LEGACY_IRON_GOLEM`'s refused floors.
fn golem_floor_ok(name: &str) -> bool {
    !matches!(
        name,
        "minecraft:cobweb"
            | "minecraft:cactus"
            | "minecraft:glass_pane"
            | "minecraft:conduit"
            | "minecraft:ice"
            | "minecraft:tnt"
            | "minecraft:glowstone"
            | "minecraft:beacon"
            | "minecraft:sea_lantern"
            | "minecraft:frosted_ice"
            | "minecraft:tinted_glass"
            | "minecraft:glass"
    ) && !name.ends_with("_stained_glass_pane")
        && !name.ends_with("_stained_glass")
        && !name.ends_with("leaves")
}
/// One attempt of `SpawnUtil.trySpawnMob(IRON_GOLEM, ..., 8 across, 6 up and
/// down, LEGACY_IRON_GOLEM)`: a column drawn near `start`, searched down from
/// 6 above for a solid floor (or powder snow) under air or a liquid block.
/// Returns the block the golem would stand in.
fn golem_attempt<L: super::spawn_rules::SpawnLevel>(
    l: &L,
    start: [i32; 3],
    random: &mut impl RandomSource,
) -> Option<[i32; 3]> {
    let dx = random.next_int_bound(17).unwrap_or(8) - 8;
    let dz = random.next_int_bound(17).unwrap_or(8) - 8;
    let (x, z) = (start[0] + dx, start[2] + dz);
    let name = |y: i32| -> &str { &l.facts().get(l.state(x, y, z)).name };
    let mut y = start[1] + 6;
    let mut above = l.state(x, y, z);
    for _ in 0..=12 {
        y -= 1;
        let here = l.state(x, y, z);
        let above_name = &*l.facts().get(above).name;
        // BlockState.liquid(): a water or lava block (not a waterlogged one).
        let open = l.facts().is_air(above)
            || above_name == "minecraft:water"
            || above_name == "minecraft:lava";
        let solid = l.mob_data().state(here).flags & super::data::SOLID != 0
            || name(y) == "minecraft:powder_snow";
        if golem_floor_ok(name(y)) && open && solid {
            return Some([x, y + 1, z]);
        }
        above = here;
    }
    None
}
/// `IronGolem.checkSpawnObstruction`: a floor with a full top face, its feet
/// free whatever fluid is there, the two blocks above free, and
/// `LevelReader.isUnobstructed`: no `blocksBuilding` entity's box overlaps
/// the fresh golem's. `blockers` is that population's boxes (spectators
/// already excluded by whoever gathered them); for box against box,
/// `Shapes.joinIsNotEmpty(AND)` is strict AABB overlap.
fn golem_fits<L: super::spawn_rules::SpawnLevel>(
    l: &L,
    [x, y, z]: [i32; 3],
    blockers: &[Aabb],
    width: f32,
    height: f32,
) -> bool {
    use super::spawn_rules::is_valid_empty_spawn;
    // entityCanStandOn: Block.isFaceFull(collision shape, UP).
    let floor = l.mob_data().state(l.state(x, y - 1, z));
    let stands = floor.flags & super::data::STURDY_TOP != 0 && floor.top >= 1.0;
    // isValidEmptySpawnBlock with Fluids.EMPTY: open water is free too.
    let feet = is_valid_empty_spawn(Species::IronGolem, l, x, y, z)
        || &*l.facts().get(l.state(x, y, z)).name == "minecraft:water";
    let golem_box = super::spawn_selection::spawn_box(
        f64::from(x) + 0.5,
        f64::from(y),
        f64::from(z) + 0.5,
        width,
        height,
    );
    stands
        && feet
        && is_valid_empty_spawn(Species::IronGolem, l, x, y + 1, z)
        && is_valid_empty_spawn(Species::IronGolem, l, x, y + 2, z)
        && !blockers.iter().any(|b| b.intersects(golem_box))
}
/// `SpawnUtil.trySpawnMob(IRON_GOLEM, MOB_SUMMONED, level, start, 10, 8, 6,
/// LEGACY_IRON_GOLEM, false)`: up to ten columns tried. In each spot found
/// `create` makes the golem (`EntityType.create`: the yaw drawn here, then its
/// `finalizeSpawn` draws, see [`finalize_summoned_golem`]); it is kept only
/// when `IronGolem.checkSpawnObstruction` passes, and discarded otherwise.
pub fn summon_golem<L: super::spawn_rules::SpawnLevel, R: RandomSource, T>(
    l: &L,
    start: [i32; 3],
    blockers: &[Aabb],
    width: f32,
    height: f32,
    random: &mut R,
    mut create: impl FnMut(&mut R, horizon_core::geometry::Vec3, f32) -> T,
) -> Option<T> {
    for _ in 0..10 {
        let Some([x, y, z]) = golem_attempt(l, start, random) else {
            continue;
        };
        // Mth.wrapDegrees(nextFloat() * 360).
        let mut yaw = random.next_float() * 360.0;
        if yaw >= 180.0 {
            yaw -= 360.0;
        }
        let at =
            horizon_core::geometry::Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5);
        let golem = create(random, at, yaw);
        if golem_fits(l, [x, y, z], blockers, width, height) {
            return Some(golem);
        }
    }
    None
}
/// `Mob.finalizeSpawn` for a summoned iron golem, from the level's random:
/// the follow range spawn bonus and left-handedness.
pub fn finalize_summoned_golem(m: &mut Mob, random: &mut impl RandomSource) {
    super::finalize::mob_spawn(m, random);
}
/// `Villager.canBreed`: enough food (by the values of `items`), awake and an
/// adult.
pub fn can_breed(m: &Mob, items: &Items) -> bool {
    m.species() == Species::Villager
        && m.extra.age == 0
        && !sleeping(m)
        && ext(m).map_or(0, |e| e.food_level + e.food_in_inventory(items)) >= 12
}
/// [`can_breed`] by the registry of `w`: a world without item data counts no
/// food, so its villagers never breed.
pub fn can_breed_in(m: &Mob, w: &MobWorld) -> bool {
    w.items.is_some_and(|items| can_breed(m, items))
}
/// [`Ext::eat_and_digest`] by the registry of `w`, for a parent of
/// `VillagerMakeLove`: breeding needs that registry ([`can_breed_in`]).
pub fn eat_and_digest_in(m: &mut Mob, w: &MobWorld) {
    if let Some(items) = w.items {
        ext_mut(m).eat_and_digest(items);
    }
}

/// The saved fields (`FoodLevel`, `Gossips`, `LastGossipDecay`, `Inventory`,
/// `LivingEntity`'s `sleeping_pos` and the sleep and golem memories).
pub fn write_nbt(m: &Mob, map: &mut horizon_core::nbt::Compound) {
    use horizon_core::nbt::Tag;
    if let Some(p) = sleeping_pos(m) {
        map.insert("sleeping_pos".into(), Tag::IntArray(p.to_vec()));
    } else {
        // LivingEntity.addAdditionalSaveData omits an absent modeled position.
        map.remove(&"sleeping_pos".into());
    }
    // Horizon rebuilds tickets from memories. Keep the exceptions across
    // chunk unloads, where a replaced POI can still be remembered.
    map.remove(&"horizon:released_pois".into());
    let Some(e) = ext(m) else { return };
    if !e.released_pois.is_empty() {
        map.insert(
            "horizon:released_pois".into(),
            Tag::List(
                e.released_pois
                    .iter()
                    .map(|p| Tag::IntArray(p.to_vec()))
                    .collect(),
            ),
        );
    }
    map.insert(
        "FoodLevel".into(),
        Tag::Byte(e.food_level.clamp(-128, 127) as i8),
    );
    map.insert("Gossips".into(), e.gossips.to_nbt());
    map.insert("LastGossipDecay".into(), Tag::Long(e.last_gossip_decay));
    map.insert("Inventory".into(), carried_nbt(&e.inventory));
}
/// The memories of `Brain.memories` the villager keeps besides positions.
pub fn write_memories(m: &Mob, memories: &mut Vec<(&'static str, horizon_core::nbt::Tag)>) {
    use super::villager_brain::{Memories, NEVER, Slot};
    use horizon_core::nbt::Tag;
    fn push<T>(
        out: &mut Vec<(&'static str, Tag)>,
        key: &'static str,
        slot: &Slot<T>,
        encode: impl FnOnce(&T) -> Tag,
    ) {
        if let Some(value) = slot.get() {
            let mut fields = vec![("value", encode(value))];
            if slot.ttl() != NEVER {
                fields.push(("ttl", Tag::Long(slot.ttl())));
            }
            out.push((key, Tag::compound(fields)));
        }
    }
    let Some(e) = ext(m) else { return };
    let fallback = Memories::default();
    let mm = e
        .brain
        .as_ref()
        .map(|b| &b.mem)
        .or(e.saved_memories.as_deref())
        .unwrap_or(&fallback);
    // The three established position fields are written by entity_nbt; replace
    // them only when the live brain has a value (and therefore a possible TTL).
    for (key, slot) in [
        ("minecraft:home", &mm.home),
        ("minecraft:job_site", &mm.job_site),
        ("minecraft:meeting_point", &mm.meeting_point),
        ("minecraft:potential_job_site", &mm.potential_job_site),
    ] {
        if slot.present() {
            memories.retain(|(k, _)| *k != key);
            let dimension = memory_dimension(m, key);
            push(memories, key, slot, |p| {
                Tag::compound([
                    ("dimension", Tag::String(dimension.into())),
                    ("pos", Tag::IntArray(p.to_vec())),
                ])
            });
        }
    }
    push(
        memories,
        "minecraft:golem_detected_recently",
        &mm.golem_detected_recently,
        |v| Tag::Byte(i8::from(*v)),
    );
    if mm.last_slept.present() {
        push(memories, "minecraft:last_slept", &mm.last_slept, |v| {
            Tag::Long(*v)
        });
    } else if e.brain.is_none()
        && e.saved_memories.is_none()
        && let Some(t) = e.last_slept
    {
        memories.push((
            "minecraft:last_slept",
            Tag::compound([("value", Tag::Long(t))]),
        ));
    }
    push(memories, "minecraft:last_woken", &mm.last_woken, |v| {
        Tag::Long(*v)
    });
}

pub fn read_nbt(m: &mut Mob, tag: &horizon_core::nbt::Tag) {
    use horizon_core::nbt::Tag;
    fn int(t: Option<&Tag>) -> Option<i64> {
        match t {
            Some(Tag::Int(v)) => Some(i64::from(*v)),
            Some(Tag::Byte(v)) => Some(i64::from(*v)),
            Some(Tag::Short(v)) => Some(i64::from(*v)),
            Some(Tag::Long(v)) => Some(*v),
            _ => None,
        }
    }
    let memories = tag.get("Brain").and_then(|b| b.get("memories"));
    let mut saved = super::villager_brain::Memories::default();
    fn read<T>(
        memories: Option<&Tag>,
        key: &str,
        slot: &mut super::villager_brain::Slot<T>,
        decode: impl FnOnce(&Tag) -> Option<T>,
    ) {
        if let Some(entry) = memories.and_then(|m| m.get(key))
            && let Some(value) = entry.get("value").and_then(decode)
        {
            // `ExpirableValue.codec`: a lenient optional `Codec.LONG`.
            match int(entry.get("ttl")) {
                Some(ttl) => slot.set_ttl(value, ttl),
                None => slot.set(value),
            }
        }
    }
    // `GlobalPos.CODEC`: the dimension rides with the position; a missing
    // or unreadable one keeps the overworld these memories are made in.
    let mut dimensions: [Option<&'static str>; 4] = [None; 4];
    fn global_pos(
        v: &Tag,
        slot: usize,
        dimensions: &mut [Option<&'static str>; 4],
    ) -> Option<[i32; 3]> {
        match v.get("pos") {
            Some(Tag::IntArray(p)) if p.len() == 3 => {
                if let Some(Tag::String(d)) = v.get("dimension") {
                    dimensions[slot] = Some(super::allay::dimension_id(&d.to_string_lossy()));
                }
                Some([p[0], p[1], p[2]])
            }
            _ => None,
        }
    }
    read(memories, "minecraft:home", &mut saved.home, |v| {
        global_pos(v, 0, &mut dimensions)
    });
    read(memories, "minecraft:job_site", &mut saved.job_site, |v| {
        global_pos(v, 1, &mut dimensions)
    });
    read(
        memories,
        "minecraft:meeting_point",
        &mut saved.meeting_point,
        |v| global_pos(v, 2, &mut dimensions),
    );
    read(
        memories,
        "minecraft:potential_job_site",
        &mut saved.potential_job_site,
        |v| global_pos(v, 3, &mut dimensions),
    );
    read(
        memories,
        "minecraft:golem_detected_recently",
        &mut saved.golem_detected_recently,
        |v| int(Some(v)).map(|v| v != 0),
    );
    read(
        memories,
        "minecraft:last_slept",
        &mut saved.last_slept,
        |v| int(Some(v)),
    );
    read(
        memories,
        "minecraft:last_woken",
        &mut saved.last_woken,
        |v| int(Some(v)),
    );
    let e = ext_mut(m);
    e.memory_dimensions = dimensions;
    e.released_pois.clear();
    if let Some(Tag::List(entries)) = tag.get("horizon:released_pois") {
        for entry in entries.iter().take(4) {
            if let Tag::IntArray(p) = entry
                && p.len() == 3
            {
                e.released_pois.push([p[0], p[1], p[2]]);
            }
        }
    }
    // `Villager.readAdditionalSaveData`: finalized iff `VillagerDataFinalized`
    // is true or `VillagerData` decoded from the save.
    e.data_finalized = crate::mobs::villager::professions::save::has_decoded_villager_data(tag)
        || crate::entity_nbt::flag(tag, "VillagerDataFinalized");
    // `getByteOr("FoodLevel", 0)`: any number, narrowed to a byte.
    e.food_level = i32::from(int(tag.get("FoodLevel")).unwrap_or(0) as i8);
    e.gossips = tag
        .get("Gossips")
        .map(crate::gossip::Gossips::from_nbt)
        .unwrap_or_default();
    e.last_gossip_decay = int(tag.get("LastGossipDecay")).unwrap_or(0);
    e.last_slept = saved.last_slept.value();
    e.saved_memories = Some(Box::new(saved));
    // LivingEntity.readAdditionalSaveData: asleep in the bed again (the
    // pose; `ai_step` turns it the way the bed faces, or wakes it when the
    // bed is gone, as `baseTick`'s first tick does).
    e.sleeping_pos = match tag.get("sleeping_pos") {
        Some(Tag::IntArray(a)) if a.len() == 3 => Some([a[0], a[1], a[2]]),
        _ => None,
    };
    let asleep = e.sleeping_pos.is_some();
    // InventoryCarrier.readInventoryFromTag -> SimpleContainer.fromItemList.
    if let Some(Tag::List(items)) = tag.get("Inventory") {
        // Without the world's prototypes here; `Mob::clean_saved_stacks` reads it again.
        let inventory = load_container(m, items, INVENTORY_SLOTS, &Default::default());
        ext_mut(m).inventory = inventory;
    }
    if asleep {
        m.extra.ints[1] = bed_facing_code(None);
    }
}

/// The villager's brain tick. While the parallel mob tick is on it draws from a random of its own, so
/// that no other mob's turn is waited for (`parallel::villagers_own_random`); the level's random otherwise.
/// The seed comes from the mob's id and the game time, not from a draw, so the villager's entity random
/// (movement, looks, sounds) keeps vanilla's sequence.
pub fn tick_brain(
    m: &mut Mob,
    w: &MobWorld,
    level_random: &mut crate::health::DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    tick_brain_with(
        crate::parallel::villagers_own_random(),
        m,
        w,
        level_random,
        events,
    );
}

fn tick_brain_with(
    own_random: bool,
    m: &mut Mob,
    w: &MobWorld,
    level_random: &mut crate::health::DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if own_random {
        // The parallel tick's stand-in for the level random, as `mob_turn_random` is for a mob's turn.
        let mut own = horizon_core::random::LevelRandom::for_level(
            horizon_core::random::LegacyRandom::new(brain_seed(m.id, w.game_time)),
        );
        super::villager_brain::tick(
            m,
            w,
            &mut level_random.reborrow_with_random(&mut own),
            events,
        );
    } else {
        super::villager_brain::tick(m, w, level_random, events);
    }
}

/// A seed for one villager's brain tick: a splitmix64 mix of the mob's id and the game time.
fn brain_seed(id: u32, game_time: i64) -> i64 {
    let mut z = (u64::from(id) << 32) ^ (game_time as u64);
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)) as i64
}

#[cfg(test)]
mod tests;
