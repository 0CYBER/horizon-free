//! Game events and sculk on the game side: dispatching events to sculk
//! sensors, shriekers and wardens (`GameEventDispatcher`), the vibration
//! ticker, redstone output, resonance, shrieks and warden summoning
//! (`SculkShriekerBlockEntity`, `SpawnUtil`), catalysts feeding the sculk
//! spreader from deaths, and the darkness wardens and shriekers cast.
use super::{Game, Result, commands::R};
use horizon_client::actions::Action;
use horizon_client::join_seq::ListStamp;
use horizon_client::{
    containers::BlockEntity,
    effects::{EffectInstance, PlayerEffects},
    fast_hash::{FxHashMap, FxHashSet},
    mobs::{Mob, Species, Who, allay, equine, warden, warden_brain},
    particles::{ParticleOptions, ParticleType},
    sculk::{self, Context, Info, SculkEntity, SculkKind, WardenSpawnTracker},
    text::Text,
};
use horizon_client_core::who::EventSource;
use horizon_core::{
    geometry::{Aabb, Direction, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::level::sculk::{
    CALIBRATED_ACTIVE_TICKS, PULSE_TICKS, SENSOR_ACTIVE_TICKS, SHRIEKING_TICKS,
};
use horizon_world::registry::BlockStateId;
use mod_api::client::particles::PositionSource;
use std::collections::HashSet;

/// An entity standing on a block for `stepOn`: the event's source, its
/// position, and for a dropped item its thrower's UUID (`ItemEntity.getOwner`).
#[derive(Clone, Copy)]
struct Standing {
    source: EventSource,
    thrower: Option<[i32; 4]>,
    at: [f64; 3],
    step: BlockPos,
}
impl Standing {
    fn of(source: EventSource, p: Vec3) -> Self {
        Self {
            source,
            thrower: None,
            at: [p.x, p.y, p.z],
            step: BlockPos::containing(p.subtract(Vec3::new(0.0, 0.2, 0.0))),
        }
    }
}

pub const HELP: &[&str] = &[
    "sculk                          sculk listeners, the warning level and the darkness blend",
    "sculk charge X Y Z AMOUNT      a mob dying there with that much experience (the nearest catalyst takes it)",
    "sculk warn LEVEL               set the player's warden warning level",
    "sculk dig                      end the minute of calm of every warden",
];

/// The sculk block kinds by state id, built once.
#[derive(Default)]
struct Tables {
    built: bool,
    /// 0 none, 1 sensor, 2 calibrated sensor, 3 shrieker, 4 catalyst.
    kinds: Vec<u8>,
    occludes: Vec<bool>,
    dampens: Vec<bool>,
    resonator: Vec<bool>,
    /// The `minecraft:climbable` tag, and the two redstone ores: read for
    /// every mob on every tick.
    climbable: Vec<bool>,
    redstone_ore: Vec<bool>,
}
/// `SculkSensorBlock.getAnalogOutputSignal`: the last vibration's frequency
/// while the sensor is active.
pub(super) fn sensor_signal(
    world: &horizon_client::world::World,
    behaviours: &horizon_world::level::Behaviours,
    state: BlockStateId,
    pos: BlockPos,
) -> Option<i32> {
    match world.block_entities.get(&(pos.x, pos.y, pos.z)) {
        Some(BlockEntity::Sculk(e))
            if matches!(e.kind, SculkKind::Sensor | SculkKind::Calibrated) =>
        {
            Some(if behaviours.sculk_sensor_active(state) {
                e.last_frequency
            } else {
                0
            })
        }
        _ => None,
    }
}
/// What `tick_vehicle_sculk_events` reads of a minecart or a boat.
#[derive(Clone, Copy, Debug)]
struct VehicleMotion {
    id: u32,
    at: Vec3,
    bounds: Aabb,
    support: Option<BlockPos>,
    on_ground: bool,
    /// `Entity.isOnRails`: only a minecart's `onRails`.
    on_rails: bool,
    /// `Entity.isInWater`.
    in_water: bool,
}
/// `Entity.moveDist` / `nextStep` and the last state, per entity.
#[derive(Clone, Copy, Debug)]
struct Steps {
    move_dist: f32,
    next_step: f32,
    last: [f64; 3],
    on_ground: bool,
    in_water: bool,
}
#[derive(Default)]
pub(super) struct PlayerEvents {
    steps: Option<Steps>,
    last_health: Option<f32>,
    mount: Option<(u32, [f64; 3])>,
}

#[derive(Default)]
pub(super) struct SculkState {
    /// The warning level toward a warden of the player in place: the game's
    /// own, or a served player's own (`Guest::warden`) for their turn.
    pub tracker: WardenSpawnTracker,
    tables: Tables,
    /// The sculk block entities in the order they were added.
    index: Index,
    pub known: HashSet<(i32, i32)>,
    /// The chunk map's membership revision `known` was taken at.
    pub known_revision: Option<u64>,
    // Keyed by mob ids the server gives out: the fast hasher is safe.
    steps: FxHashMap<Who, Steps>,
    /// The same for each minecart and boat, by entity id.
    vehicle_steps: FxHashMap<u32, Steps>,
    /// The vehicle each rider had last tick and where it stood.
    mounts: FxHashMap<Who, (u32, [f64; 3])>,
    /// How many health-taking hits were already posted for each mob.
    damaged: FxHashMap<u32, u64>,
    /// Mobs teleported since this scan's snapshot: their sample is stale.
    teleported: FxHashSet<u32>,
    /// Set while the mobs' events are posted (`tick_mob_sculk_events`).
    mob_slots: Option<MobSlots>,
    last_health: Option<f32>,
    /// The darkness effect's blend factor, previous and current tick.
    pub darkness: (f32, f32),
    /// Who causes the block changes being processed (the player's actions, or a
    /// breaking entity a mod named, living or not).
    pub actor: Option<EventSource>,
    ticks: u32,
    pub tracker_loaded: bool,
    /// Who sets off the shrieker `try_shriek` is trying, whose tracker
    /// `try_to_warn` warns with (`try_shriek_by`).
    shrieker: ShriekPlayer,
    /// The vibration the sensor `activate_sensor` activates for, as it was
    /// heard (`activate_sensor_by`): its relayed events keep that source.
    heard: Option<Info>,
    /// The served player who threw the projectile whose landing
    /// `projectile_landed_event` posts, by UUID (`projectile_landed_by`).
    thrower: Option<[i32; 4]>,
    /// The wardens' and allays' slots in the mob list, and the list they were
    /// read from: see `listener_slots`.
    listeners: Vec<u32>,
    listeners_of: Option<ListStamp>,
    /// Whether `steps`, `damaged`, `mounts` and `vehicle_steps` were primed
    /// for the current stretch with a listener present (see
    /// `sculk_prime_entity_trackers`). An idle tick drops them all, so the
    /// first active tick primes instead of replaying what happened while
    /// nothing could hear it.
    trackers_primed: bool,
    /// Reusable per-tick scratch buffers to avoid reallocating every tick in
    /// `sculk_step_on` and `tick_mob_sculk_events`.
    standing_scratch: Vec<Standing>,
    mob_snapshot_scratch: Vec<(
        u32,
        [f64; 3],
        bool,
        bool,
        Species,
        u64,
        Option<u32>,
        u32,
        bool,
        Option<[i32; 3]>,
    )>,
    mob_slots_scratch: Option<MobSlots>,
    alive_scratch: FxHashSet<u32>,
}

/// The player who set a shrieker off, as far as their warden spawn tracker
/// goes (`SculkShriekerBlockEntity.tryShriek`'s `player`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ShriekPlayer {
    /// The player in place: a served player in their turn, else the game's own.
    #[default]
    InPlace,
    /// A served player outside their turn, by connection.
    Guest(u32),
    /// A player whose tracker is out of reach: one who left since, or the
    /// player in place on a server, which has none of its own.
    Gone,
}

/// Where a warned player's tracker is kept while `try_to_warn` reads it.
#[derive(Clone, Copy)]
enum Kept {
    InPlace,
    Guest(usize),
    Gone,
}

/// How far from a warden's or an allay's feet an event may be heard: their
/// listeners reach 16 blocks from the eye's block (`warden::listen`,
/// `allay::listen`), the eye stands under 3 blocks up, and flooring to blocks
/// adds under 2. Past this they do nothing with it.
const LISTENING_MOB_REACH: f64 = 24.0;

fn dist_sqr_f(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum()
}

/// The source of a blast's `minecraft:explode` (`ServerExplosion.source`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::game) struct BlastEventSource {
    /// The entity `level.explode` was given: a creeper, a primed TNT, a wind
    /// charge, a fireball; none for a bed or a respawn anchor.
    pub source: Option<EventSource>,
    /// That projectile's live owner (`Projectile.getOwner`).
    pub owner: Option<Who>,
    /// The LAN guest `Who::Player` stands for in `source` or `owner`.
    pub guest: Option<u32>,
    /// `source` is the mob blowing itself up (a creeper): it is still alive
    /// in vanilla's level while its blast goes off (`Creeper.explodeCreeper`
    /// discards it after), though it may have left the mob list already.
    pub exploding: bool,
    /// The exploding source's bounds, captured while it was still in the mob
    /// list: `Warden.canTargetEntity`'s border check reads them after the
    /// source has gone (`None` keeps the captured verdict).
    pub source_bounds: Option<Aabb>,
}
impl BlastEventSource {
    /// A blast set off by `source` itself.
    pub(in crate::game) fn of(source: EventSource) -> Self {
        Self {
            source: Some(source),
            ..Self::default()
        }
    }
    /// A blast of the projectile `id`, shot by `owner` (`guest` when a LAN
    /// guest shot it).
    pub(in crate::game) fn projectile(id: u32, owner: Option<Who>, guest: Option<u32>) -> Self {
        Self {
            source: Some(EventSource::Entity(id)),
            owner,
            guest: guest.filter(|_| owner == Some(Who::Player)),
            exploding: false,
            source_bounds: None,
        }
    }
}

/// Where each mob is in `Game::mobs` while the mobs' events are posted, for
/// the thousands of lookups by id they make, and whether any mob listens.
struct MobSlots {
    /// The first slot of each id, as a scan would find.
    by_id: FxHashMap<u32, usize>,
    /// The wardens and allays (the mobs that listen): slot and id.
    listeners: Vec<(usize, u32)>,
    /// `Game::next_entity` when they were taken: unchanged, no mob joined.
    next_entity: u32,
}

impl SculkState {
    pub(super) fn swap_player(&mut self, other: &mut PlayerEvents) {
        let steps = self.steps.remove(&Who::Player);
        if let Some(guest) = other.steps.take() {
            self.steps.insert(Who::Player, guest);
        }
        other.steps = steps;
        let mount = self.mounts.remove(&Who::Player);
        if let Some(guest) = other.mount.take() {
            self.mounts.insert(Who::Player, guest);
        }
        other.mount = mount;
        std::mem::swap(&mut self.last_health, &mut other.last_health);
    }

    /// Exchange the level-held parts (its sculk block entities, the chunks
    /// scanned for them, and its minecarts' and boats' steps) with another
    /// level's (game/world/levels.rs).
    pub(super) fn swap_level(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.index, &mut other.index);
        std::mem::swap(&mut self.known, &mut other.known);
        std::mem::swap(&mut self.vehicle_steps, &mut other.vehicle_steps);
        // `steps`/`damaged`/`mounts` stay with this state across levels, so
        // neither level's priming may be trusted after a swap: the next
        // active tick in either primes from its own entities.
        self.trackers_primed = false;
        other.trackers_primed = false;
    }
}
/// An insertion-ordered set of block positions (`Level.blockEntityTickers`
/// keeps the order block entities were added in).
#[derive(Default)]
struct Index {
    order: Vec<(i32, i32, i32)>,
    set: HashSet<(i32, i32, i32)>,
    /// The positions by 32-block cell, each with its rank: ranks only grow,
    /// so sorting by them gives `order`'s order. Every mob's step posts a
    /// game event, and the listeners near it are read from at most eight
    /// cells instead of the whole level's.
    cells: FxHashMap<(i32, i32, i32), Vec<(u64, (i32, i32, i32))>>,
    next: u64,
}
fn index_cell(key: (i32, i32, i32)) -> (i32, i32, i32) {
    (key.0 >> 5, key.1 >> 5, key.2 >> 5)
}
impl Index {
    fn insert(&mut self, key: (i32, i32, i32)) {
        if self.set.insert(key) {
            self.order.push(key);
            self.cells
                .entry(index_cell(key))
                .or_default()
                .push((self.next, key));
            self.next += 1;
        }
    }
    fn remove(&mut self, key: &(i32, i32, i32)) {
        if self.set.remove(key) {
            self.order.retain(|k| k != key);
            let cell = index_cell(*key);
            if let Some(list) = self.cells.get_mut(&cell) {
                list.retain(|(_, k)| k != key);
                if list.is_empty() {
                    self.cells.remove(&cell);
                }
            }
        }
    }
    /// The positions whose `dist_sqr` to `at` is at most `radius` squared,
    /// in `order`'s order: what filtering `iter` gives.
    fn within(&self, at: [i32; 3], radius: i32) -> Vec<(i32, i32, i32)> {
        let limit = i64::from(radius * radius);
        let span = |v: i32| {
            let cell = |w: i64| (w >> 5).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            cell(i64::from(v) - i64::from(radius))..=cell(i64::from(v) + i64::from(radius))
        };
        let mut found: Vec<(u64, (i32, i32, i32))> = Vec::new();
        for x in span(at[0]) {
            for y in span(at[1]) {
                for z in span(at[2]) {
                    if let Some(list) = self.cells.get(&(x, y, z)) {
                        found.extend(list.iter().filter(|(_, k)| dist_sqr(at, *k) <= limit));
                    }
                }
            }
        }
        found.sort_unstable_by_key(|(rank, _)| *rank);
        found.into_iter().map(|(_, k)| k).collect()
    }
    fn contains(&self, key: &(i32, i32, i32)) -> bool {
        self.set.contains(key)
    }
    fn iter(&self) -> impl Iterator<Item = &(i32, i32, i32)> {
        self.order.iter()
    }
    fn retain(&mut self, mut keep: impl FnMut(&(i32, i32, i32)) -> bool) {
        self.order.retain(|k| keep(k));
        self.set.retain(|k| keep(k));
        self.cells.retain(|_, list| {
            list.retain(|(_, k)| keep(k));
            !list.is_empty()
        });
    }
}
const KIND_SENSOR: u8 = 1;
const KIND_CALIBRATED: u8 = 2;
const KIND_SHRIEKER: u8 = 3;
const KIND_CATALYST: u8 = 4;

fn center(p: (i32, i32, i32)) -> [f64; 3] {
    [
        f64::from(p.0) + 0.5,
        f64::from(p.1) + 0.5,
        f64::from(p.2) + 0.5,
    ]
}
fn block_of(p: [f64; 3]) -> [i32; 3] {
    [
        p[0].floor() as i32,
        p[1].floor() as i32,
        p[2].floor() as i32,
    ]
}
fn dist_sqr(a: [i32; 3], b: (i32, i32, i32)) -> i64 {
    let d = |x: i32, y: i32| i64::from(x) - i64::from(y);
    d(a[0], b.0).pow(2) + d(a[1], b.1).pow(2) + d(a[2], b.2).pow(2)
}

impl Game<'_> {
    /// Run `f` with the player as the cause of the block changes it makes.
    pub(super) fn with_player_actor<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.with_sculk_actor(Some(Who::Player.into()), f)
    }
    /// Run `f` with `actor` as the cause of the block changes it makes.
    pub(super) fn with_sculk_actor<T>(
        &mut self,
        actor: Option<EventSource>,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let prior = std::mem::replace(&mut self.sculk.actor, actor);
        let out = f(self);
        self.sculk.actor = prior;
        out
    }

    /// The `sculk` control command: listeners and their vibrations, or a
    /// test charge for the nearest catalyst.
    pub(super) fn sculk_command(&mut self, words: &[&str]) -> Result<serde_json::Value> {
        match words.get(1).copied() {
            Some("charge") => {
                let num = |i: usize| -> Result<f64> {
                    Ok(words.get(i).ok_or("missing argument")?.parse::<f64>()?)
                };
                let at = [num(2)?, num(3)?, num(4)?];
                let amount = num(5)? as u32;
                let taken = self.catalyst_takes_experience(at, |_| amount);
                Ok(serde_json::json!({ "ok": true, "taken": taken }))
            }
            Some("dig") => {
                // Let every warden's minute of calm run out.
                for m in self
                    .mobs
                    .iter_mut()
                    .filter(|m| m.species() == Species::Warden)
                {
                    warden::expire_dig_cooldown(m);
                }
                Ok(serde_json::json!({ "ok": true }))
            }
            Some("warn") => {
                let level = words.get(2).ok_or("missing level")?.parse::<i32>()?;
                self.sculk.tracker.set_warning_level(level);
                Ok(serde_json::json!({ "ok": true }))
            }
            _ => Ok(self.sculk_status()),
        }
    }
    /// The `sculk` control command's listing.
    pub(super) fn sculk_status(&self) -> serde_json::Value {
        let listeners: Vec<serde_json::Value> = self
            .sculk
            .index
            .iter()
            .filter_map(|key| match self.world.block_entities.get(key) {
                Some(BlockEntity::Sculk(e)) => Some(serde_json::json!({
                    "pos": [key.0, key.1, key.2],
                    "kind": e.id(),
                    "current": e.vibration.current.map(|i| i.event),
                    "travel": e.vibration.travel,
                    "last_frequency": e.last_frequency,
                    "warning_level": e.warning_level,
                    "cursors": e.spreader.cursors.len(),
                })),
                _ => None,
            })
            .collect();
        serde_json::json!({
            "listeners": listeners,
            "warning_level": self.sculk.tracker.warning_level,
            "cooldown": self.sculk.tracker.cooldown_ticks,
            "darkness": self.sculk.darkness.1,
            "chunks_known": self.sculk.known.len(),
        })
    }
    /// `WardenSpawnTrackerCommand`: the source player's tracker, cleared or set
    /// to a warning level (`getPlayerOrException`: a mob or the server is refused).
    pub(super) fn cmd_warden_spawn_tracker(&mut self, level: Option<i32>) -> R<i32> {
        self.source_player()?;
        self.load_warden_tracker();
        let key = match level {
            Some(level) => {
                self.sculk.tracker.set_warning_level(level);
                "commands.warden_spawn_tracker.set.success.single"
            }
            None => {
                self.sculk.tracker.reset();
                "commands.warden_spawn_tracker.clear.success.single"
            }
        };
        // `sendFeedback` → `sendSuccess(…, broadcast = true)`: a silent source
        // prints nothing, and the other operators hear it.
        let name = self.source_display_name();
        self.feedback(Text::translate(key, &[name]));
        Ok(1)
    }
    /// `ServerPlayer`'s `warden_spawn_tracker` from the player data.
    pub(super) fn load_warden_tracker(&mut self) {
        if self.sculk.tracker_loaded {
            return;
        }
        self.sculk.tracker_loaded = true;
        let saved = self.level.player_extra.as_ref();
        if let Some(tag) = saved.and_then(|p| p.get("warden_spawn_tracker")) {
            self.sculk.tracker = WardenSpawnTracker::from_nbt(tag);
        }
    }
    /// The tracker as saved, once it has been loaded.
    pub(super) fn warden_tracker_tag(&self) -> Option<horizon_core::nbt::Tag> {
        self.sculk
            .tracker_loaded
            .then(|| self.sculk.tracker.to_nbt())
    }
    /// Write the tracker into the player data being saved. With a LAN owner,
    /// `store_owner` rewrites that from the owner's guest, whose own tracker
    /// (`Guest::warden`) `playerdata::store` writes.
    pub(super) fn save_warden_tracker(&mut self) {
        // Vanilla always stores it: read the saved one before writing.
        self.load_warden_tracker();
        let Some(tag) = self.warden_tracker_tag() else {
            return;
        };
        let extra = self
            .level
            .player_extra
            .get_or_insert_with(|| horizon_core::nbt::Tag::Compound(Default::default()));
        if let horizon_core::nbt::Tag::Compound(map) = extra {
            map.insert("warden_spawn_tracker".into(), tag);
        }
    }
    /// Who is causing the block changes being processed, when it is a living
    /// actor (a non-living cause has no `Who`).
    pub(super) fn sculk_actor(&self) -> Option<Who> {
        self.sculk.actor.and_then(EventSource::actor)
    }

    // ---- setup and the block entity index ----

    pub(super) fn sculk_prepare(&mut self) {
        if self.sculk.tables.built {
            return;
        }
        let registry = &self.pack.assets.registry;
        let n = registry.len();
        let tag = |name: &str| {
            self.res
                .items()
                .block_tags
                .get(name)
                .cloned()
                .unwrap_or_default()
        };
        let (wool, dampening, resonators, climbable) = (
            tag("minecraft:occludes_vibration_signals"),
            tag("minecraft:dampens_vibrations"),
            tag("minecraft:vibration_resonators"),
            tag("minecraft:climbable"),
        );
        let mut t = Tables {
            built: true,
            kinds: vec![0; n],
            occludes: vec![false; n],
            dampens: vec![false; n],
            resonator: vec![false; n],
            climbable: vec![false; n],
            redstone_ore: vec![false; n],
        };
        for i in 0..n {
            let facts = self.res.facts().get(BlockStateId(i as u32));
            let name: &str = &facts.name;
            t.kinds[i] = match name {
                "minecraft:sculk_sensor" => KIND_SENSOR,
                "minecraft:calibrated_sculk_sensor" => KIND_CALIBRATED,
                "minecraft:sculk_shrieker" => KIND_SHRIEKER,
                "minecraft:sculk_catalyst" => KIND_CATALYST,
                _ => 0,
            };
            t.occludes[i] = wool.contains(name);
            t.dampens[i] = dampening.contains(name);
            t.resonator[i] = resonators.contains(name);
            t.climbable[i] = climbable.contains(name);
            t.redstone_ore[i] = matches!(
                name,
                "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore"
            );
        }
        self.world.watched = t.kinds.iter().map(|k| *k != 0).collect();
        self.sculk.tables = t;
    }
    fn kind_of_state(&self, state: u32) -> u8 {
        self.sculk
            .tables
            .kinds
            .get(state as usize)
            .copied()
            .unwrap_or(0)
    }
    fn state_is(&self, table: &[bool], state: BlockStateId) -> bool {
        table.get(state.0 as usize).copied().unwrap_or(false)
    }
    fn entity_for_kind(kind: u8) -> Option<SculkEntity> {
        Some(SculkEntity::new(match kind {
            KIND_SENSOR => SculkKind::Sensor,
            KIND_CALIBRATED => SculkKind::Calibrated,
            KIND_SHRIEKER => SculkKind::Shrieker,
            KIND_CATALYST => SculkKind::Catalyst,
            _ => return None,
        }))
    }
    /// Find the sculk blocks of chunks that just became resident, and apply
    /// the block writes recorded since the last tick.
    pub(super) fn sculk_sync_index(&mut self) {
        // Chunks that arrived or left (every half second is plenty).
        // Nothing to do while no chunk came or went.
        let revision = self.world.chunks.membership_revision();
        if self.sculk.ticks.is_multiple_of(10) && self.sculk.known_revision != Some(revision) {
            self.sculk.known_revision = Some(revision);
            let loaded: HashSet<(i32, i32)> = self.world.chunks.keys().copied().collect();
            let arrived: Vec<(i32, i32)> = loaded.difference(&self.sculk.known).copied().collect();
            for key in arrived {
                self.sculk_scan_chunk(key);
            }
            // The blocks of every chunk that left, in one pass: a player
            // leaving unloads thousands of chunks at once.
            let gone: HashSet<(i32, i32)> = self.sculk.known.difference(&loaded).copied().collect();
            if !gone.is_empty() {
                self.sculk
                    .index
                    .retain(|p| !gone.contains(&(p.0 >> 4, p.2 >> 4)));
            }
            self.sculk.known = loaded;
        }
        self.sculk_sync_writes();
    }

    /// `LevelChunk.setBlockState`: finish sculk placement before a command
    /// or `BlockItem.updateCustomBlockEntityTag` loads saved entity fields.
    /// Call `sculk_prepare` before the block write so it is recorded.
    pub(super) fn sculk_place_entity(&mut self, key: (i32, i32, i32), state: BlockStateId) -> bool {
        if self.kind_of_state(state.0) == 0 {
            return false;
        }
        self.sculk_sync_writes_at(Some(key));
        true
    }

    fn sculk_sync_writes(&mut self) {
        self.sculk_sync_writes_at(None);
    }

    fn sculk_sync_writes_at(&mut self, only: Option<(i32, i32, i32)>) {
        let writes = match only {
            None => std::mem::take(&mut self.world.watched_writes),
            Some(target) => {
                let mut matched = Vec::new();
                self.world.watched_writes.retain(|write| {
                    if write.0 == target {
                        matched.push(*write);
                        false
                    } else {
                        true
                    }
                });
                matched
            }
        };
        for (key, old, new) in writes {
            // The index holds stored positions (`sculk_listeners_near`).
            let key = self.world.block_entities.stored(key);
            let (old_kind, new_kind) = (self.kind_of_state(old), self.kind_of_state(new));
            if old_kind == new_kind {
                continue;
            }
            // SculkShriekerBlockEntity.preRemoveSideEffects.
            if old_kind == KIND_SHRIEKER
                && let Some(BlockEntity::Sculk(e)) = self.world.block_entities.get(&key)
                && self.shrieker_shrieking(BlockStateId(old))
            {
                let warning = e.warning_level;
                self.shrieker_respond(key, BlockStateId(old), warning);
            }
            if matches!(
                self.world.block_entities.get(&key),
                Some(BlockEntity::Sculk(_))
            ) {
                self.world.block_entities.remove(&key);
            }
            self.sculk.index.remove(&key);
            if let Some(e) = Self::entity_for_kind(new_kind) {
                self.world
                    .block_entities
                    .insert(key, BlockEntity::Sculk(Box::new(e)));
                self.sculk.index.insert(key);
            }
        }
    }
    /// The listeners within `radius` of `at`, each at its alias nearest `at`. The index holds
    /// stored positions; with a chunk alias an event at an alias, or near an aliased edge, is
    /// looked up around its stored position and its aliases beside the stored chunks.
    fn sculk_listeners_near(&self, at: [i32; 3], radius: i32) -> Vec<(i32, i32, i32)> {
        let alias = self.world.chunks.alias();
        if !alias.is_some() {
            return self.sculk.index.within(at, radius);
        }
        let (sx, sz) = alias.block(at[0], at[2]);
        let mut images = vec![[sx, at[1], sz]];
        alias.aliases_near(sx >> 4, sz >> 4, 1, |(cx, cz)| {
            images.push([
                sx + ((cx - (sx >> 4)) << 4),
                at[1],
                sz + ((cz - (sz >> 4)) << 4),
            ]);
        });
        let mut near = Vec::new();
        for image in images {
            for key in self.sculk.index.within(image, radius) {
                let key = (key.0 + at[0] - image[0], key.1, key.2 + at[2] - image[2]);
                if !near.contains(&key) {
                    near.push(key);
                }
            }
        }
        near
    }
    fn sculk_scan_chunk(&mut self, key: (i32, i32)) {
        let Some(chunk) = self.world.chunks.get(&key).cloned() else {
            return;
        };
        let mut found = Vec::new();
        for (s, section) in chunk.sections.iter().enumerate() {
            let y0 = self.world.bottom_y() + s as i32 * 16;
            // Without a sculk state in its palette, no block of the section
            // is one: most sections are passed over without reading a block.
            if !section.blocks.maybe_has(|v| self.kind_of_state(v) != 0) {
                continue;
            }
            if section.blocks.uniform().is_some() {
                // A uniform section of sculk blocks does not exist.
                continue;
            }
            let mut a = [0u32; 4096];
            section.unpack(&mut a);
            for (i, v) in a.iter().enumerate() {
                if self.kind_of_state(*v) != 0 {
                    let (x, z, y) = (i & 15, (i >> 4) & 15, i >> 8);
                    found.push((
                        key.0 * 16 + x as i32,
                        y0 + y as i32,
                        key.1 * 16 + z as i32,
                        *v,
                    ));
                }
            }
        }
        for (x, y, z, state) in found {
            let pos = (x, y, z);
            if !matches!(
                self.world.block_entities.get(&pos),
                Some(BlockEntity::Sculk(_))
            ) && let Some(e) = Self::entity_for_kind(self.kind_of_state(state))
            {
                self.world
                    .block_entities
                    .insert(pos, BlockEntity::Sculk(Box::new(e)));
            }
            self.sculk.index.insert(pos);
        }
    }
    fn sculk_entity(&mut self, key: (i32, i32, i32)) -> Option<&mut SculkEntity> {
        match self.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Sculk(e)) => Some(e),
            _ => None,
        }
    }
}

include!("sculk/dispatch.rs");
include!("sculk/blocks.rs");
include!("sculk/effects.rs");
include!("sculk/entities.rs");

#[cfg(test)]
thread_local! {
    pub(super) static TEST_POSTED_EVENTS: std::cell::RefCell<Option<Vec<(&'static str, [f64; 3], Option<Who>)>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
#[path = "sculk/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sculk/command_damage_listener_tests.rs"]
mod command_damage_listener_tests;

#[cfg(test)]
#[path = "sculk/shriek_capture_tests.rs"]
mod shriek_capture_tests;

// Milking and shearing farm animals; lives here for `TEST_POSTED_EVENTS`.
#[cfg(test)]
#[path = "tests/farm_animal_interaction_tests.rs"]
mod farm_animal_interaction_tests;
