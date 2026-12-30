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

    // ---- contexts ----

    fn state_dampens(&self, state: Option<BlockStateId>) -> bool {
        state.is_some_and(|s| self.state_is(&self.sculk.tables.dampens, s))
    }
    fn current_sculk_player_uuid(&self) -> Option<u128> {
        self.lan_acting_uuid.or_else(|| {
            self.level
                .player_uuid
                .map(horizon_client::lan::playerdata::ints_uuid)
        })
    }

    /// During a guest turn the level still carries the host's UUID.
    pub(super) fn current_staff_vanished(&self) -> bool {
        self.current_sculk_player_uuid()
            .is_some_and(|uuid| self.staff_vanished(uuid))
    }

    /// `GameEvent.Context.of(player, state)`.
    pub(super) fn player_context(&self, state: Option<BlockStateId>) -> Context {
        let (dead, creative) = self
            .player
            .as_ref()
            .map_or((true, true), |p| (p.health.dead_or_dying(), self.creative));
        let hidden = self.lan.as_ref().is_some_and(|host| {
            self.current_sculk_player_uuid()
                .is_some_and(|uuid| host.hub.hidden.contains_key(&uuid))
        });
        Context {
            source: Some(Who::Player.into()),
            owner: None,
            affected_state: state,
            source_uuid: None,
            owner_uuid: None,
            dampening_state: self.state_dampens(state),
            spectator: self.spectator(),
            stepping_carefully: self.keys.held(Action::Sneak),
            dampens: false,
            targetable: !dead && !creative && !self.spectator() && !hidden,
            living: true,
            player: true,
        }
    }
    /// `GameEvent.Context.of(guest, state)`: a server player other than the
    /// window's own, read from its guest record (while it acts, its own turn
    /// swaps it into the player slot and [`Self::player_context`] reads it).
    /// Its UUID is known here, so the context names it as vanilla's does.
    pub(in crate::game) fn guest_player_context(
        &self,
        conn: u32,
        state: Option<BlockStateId>,
    ) -> Option<Context> {
        let g = self.lan.as_ref()?.hub.guest(conn)?;
        let dead = g.dead || g.health <= 0.0;
        let hidden = self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.hidden.contains_key(&g.uuid));
        Some(Context {
            source: Some(Who::Player.into()),
            owner: None,
            affected_state: state,
            source_uuid: Some(horizon_client::lan::playerdata::uuid_ints(g.uuid)),
            owner_uuid: None,
            dampening_state: self.state_dampens(state),
            spectator: g.spectator(),
            stepping_carefully: g.sneaking,
            dampens: false,
            targetable: !dead && !g.creative() && !g.spectator() && !hidden,
            living: true,
            player: true,
        })
    }
    /// `GameEvent.Context.of(mob, state)`.
    pub(super) fn mob_context(&mut self, id: u32, state: Option<BlockStateId>) -> Context {
        let mob = self.mob_slot(id).map(|i| &self.mobs[i]);
        self.context_of_mob(mob, id, state)
    }
    /// The slot of the first mob with this id, from the slots taken for the
    /// mobs' events while the mob is still there (mobs are only appended
    /// meanwhile), else from the mob index (as a scan finds it).
    fn mob_slot(&mut self, id: u32) -> Option<usize> {
        if let Some(slots) = &self.sculk.mob_slots
            && let Some(&i) = slots.by_id.get(&id)
            && self.mobs.get(i).is_some_and(|m| m.id == id)
        {
            return Some(i);
        }
        self.mob_index.find(&self.mobs, id)
    }
    fn context_of_mob(&self, mob: Option<&Mob>, id: u32, state: Option<BlockStateId>) -> Context {
        Context {
            source: Some(Who::Mob(id).into()),
            owner: None,
            affected_state: state,
            source_uuid: None,
            owner_uuid: None,
            dampening_state: self.state_dampens(state),
            spectator: false,
            stepping_carefully: mob.is_some_and(Mob::stepping_carefully),
            dampens: mob.is_some_and(|m| m.species() == Species::Warden),
            targetable: mob.is_some_and(warden::can_be_targeted),
            living: true,
            // `SculkShriekerBlockEntity.tryGetPlayer`: a player that steers it
            // (`getControllingPassenger`), not any rider.
            player: mob.is_some_and(equine::controlled),
        }
    }
    pub(in crate::game) fn who_context(
        &mut self,
        who: Option<Who>,
        state: Option<BlockStateId>,
    ) -> Context {
        match who {
            Some(Who::Player) => self.player_context(state),
            Some(Who::Mob(id)) => self.mob_context(id, state),
            None => Context {
                affected_state: state,
                dampening_state: self.state_dampens(state),
                ..Context::default()
            },
        }
    }

    /// `Entity.teleport` moves a mob without `Entity.move`: no distance is
    /// walked, so its next step counts from where it landed (#15158,
    /// mob_command_damage_vibration: a `/tp` posted a STEP).
    pub(in crate::game) fn sculk_mob_teleported(&mut self, id: u32, at: Vec3) {
        if let Some(steps) = self.sculk.steps.get_mut(&Who::Mob(id)) {
            steps.last = [at.x, at.y, at.z];
        }
        self.sculk.teleported.insert(id);
    }

    /// `GameEvent.Context.of(entity, state)` for a non-living entity.
    pub(in crate::game) fn entity_event_context(
        &self,
        id: u32,
        state: Option<BlockStateId>,
    ) -> Context {
        let item = self.dropped.iter().find(|item| item.id == id);
        self.non_living_event_context(id, state, item)
    }

    fn non_living_event_context(
        &self,
        id: u32,
        state: Option<BlockStateId>,
        item: Option<&horizon_client::entities::ItemEntity>,
    ) -> Context {
        let dampens = item.is_some_and(|item| {
            world_items!(self)
                .item_tags
                .get("minecraft:dampens_vibrations")
                .is_some_and(|tag| tag.contains(item.stack.item.as_ref()))
        });
        Context {
            source: Some(EventSource::Entity(id)),
            affected_state: state,
            dampening_state: self.state_dampens(state),
            dampens,
            ..Context::default()
        }
    }

    fn event_source_context(
        &mut self,
        source: Option<EventSource>,
        state: Option<BlockStateId>,
    ) -> Context {
        match source {
            Some(EventSource::Entity(id)) => self.entity_event_context(id, state),
            _ => self.who_context(source.and_then(EventSource::actor), state),
        }
    }
    /// `ctx` with `owner` as its projectile's owner (`VibrationInfo`'s
    /// `getProjectileOwner`), which `SculkShriekerBlockEntity.tryGetPlayer`
    /// resolves to the player who shot it.
    fn with_projectile_owner(&self, mut ctx: Context, owner: Option<Who>) -> Context {
        if owner.is_some() {
            ctx.owner = owner;
            ctx.player |= owner == Some(Who::Player) || self.rides_player(owner);
        }
        ctx
    }
    /// `LivingEntity.onEquipItem`'s game event for a mob: EQUIP when the new
    /// stack is equippable in that slot, UNEQUIP when the slot is emptied.
    pub(super) fn mob_equip_event(&mut self, id: u32, at: [f64; 3], equip: bool) {
        let event = if equip {
            "minecraft:equip"
        } else {
            "minecraft:unequip"
        };
        let ctx = self.who_context(Some(Who::Mob(id)), None);
        self.post_game_event(event, at, ctx);
    }

    // ---- posting ----

    /// `Level.gameEvent`: tell the listeners within reach.
    pub(in crate::game) fn post_game_event(
        &mut self,
        event: &'static str,
        pos: [f64; 3],
        ctx: Context,
    ) {
        #[cfg(test)]
        TEST_POSTED_EVENTS.with(|events| {
            if let Some(events) = events.borrow_mut().as_mut() {
                events.push((event, pos, ctx.source.and_then(|source| source.actor())));
            }
        });
        #[cfg(test)]
        super::item_use::interact_vibration_tests::record_event(
            event,
            pos,
            ctx.source.and_then(|source| source.actor()),
        );
        self.post_game_event_with(event, pos, |_| ctx);
    }
    /// [`Self::post_game_event`] with the context worked out only when some
    /// listener may hear the event (`GameEventDispatcher.post` visits only the
    /// listeners registered in the sections around it): most of a server's
    /// mobs are near none. A subscribed mod hook still hears every event first.
    fn post_game_event_with(
        &mut self,
        event: &'static str,
        pos: [f64; 3],
        mut make_ctx: impl FnMut(&mut Self) -> Context,
    ) {
        super::dispense_fixture::record(|| {
            format!(
                "G {},{},{} {event}",
                pos[0].floor() as i32,
                pos[1].floor() as i32,
                pos[2].floor() as i32
            )
        });
        if self.remote.is_some() {
            return;
        }
        let ctx = if mod_api::__private::listened(mod_api::HookId::VanillaGameEvent) {
            let ctx = make_ctx(self);
            // A player source outside any guest's turn (a guest boat
            // driver's splash on the common server tick) names its guest by
            // UUID in the context: the hook's cause is that guest.
            let named_player = match ctx.source {
                Some(EventSource::Player) => ctx
                    .source_uuid
                    .and_then(|uuid| self.guest_entity_by_uuid(uuid)),
                _ => None,
            };
            let cause = event_cause(ctx.source, self.lan_acting_entity, named_player);
            let mut cancel = false;
            self.native_vanilla_game_event(
                self.dim.id(),
                event,
                pos,
                cause,
                ctx.affected_state,
                &mut cancel,
            );
            if cancel {
                return;
            }
            Some(ctx)
        } else {
            None
        };
        if !self.sculk.tables.built {
            return;
        }
        let at = block_of(pos);
        let radius = sculk::notification_radius(event).min(16);
        let near = self.sculk_listeners_near(at, radius);
        // The wardens and allays that may hear it, in the mobs' order, while
        // the slots taken for the mobs' events hold; else every mob is asked.
        let mobs = self.sculk.mob_slots.as_ref().and_then(|s| {
            let mut near = Vec::new();
            for &(i, id) in &s.listeners {
                let mob = self.mobs.get(i)?;
                if mob.id != id {
                    return None;
                }
                // A mod's game-event listener may have moved it since the slots were taken.
                let from = [mob.position.x, mob.position.y, mob.position.z];
                let d = dist_sqr_f(from, pos);
                if d.is_nan() || d <= LISTENING_MOB_REACH * LISTENING_MOB_REACH {
                    near.push(i);
                }
            }
            (s.next_entity == self.next_entity).then_some(near)
        });
        // Outside the mobs' turn the index may already know there are no
        // listeners. Avoid resolving every falling entity's UUID then too.
        // The mod hook above still gets the event before this check.
        if near.is_empty()
            && mobs.as_ref().map_or_else(
                || {
                    self.mobs.is_empty()
                        || self.sculk.listeners_of == Some(self.mobs.stamp())
                            && self.sculk.listeners.is_empty()
                },
                Vec::is_empty,
            )
        {
            return;
        }
        let ctx = ctx.unwrap_or_else(|| make_ctx(self));
        // Keep tracking motion through vanish so revealing a stationary player
        // cannot replay a landing or step from their last visible position.
        if ctx.source == Some(EventSource::Player)
            && matches!(
                event,
                "minecraft:step"
                    | "minecraft:swim"
                    | "minecraft:splash"
                    | "minecraft:hit_ground"
                    | "minecraft:bounce"
                    | "minecraft:elytra_glide"
                    | "minecraft:entity_mount"
                    | "minecraft:entity_dismount"
            )
            && ctx
                .source_uuid
                .map(horizon_client::lan::playerdata::ints_uuid)
                .or_else(|| self.current_sculk_player_uuid())
                .is_some_and(|uuid| self.staff_vanished(uuid))
        {
            return;
        }
        let ctx = self.with_vibration_uuids(ctx);
        for key in near {
            self.sculk_listen(key, event, pos, &ctx);
        }
        match mobs {
            Some(mobs) => {
                for i in mobs {
                    self.mob_listen(i, event, pos, &ctx);
                }
            }
            None => {
                let stamp = self.mobs.stamp();
                let slots = self.listener_slots(stamp);
                for &i in &slots {
                    if (i as usize) < self.mobs.len() {
                        self.mob_listen(i as usize, event, pos, &ctx);
                    }
                }
                self.sculk.listeners = slots;
                self.sculk.listeners_of = Some(stamp);
            }
        }
    }
    /// The slots of the wardens and allays (the mobs that hear game events),
    /// in list order, for an event posted outside the mobs' own events. A walk
    /// over the list misses the cache once per mob, and a busy server posts
    /// hundreds of such events a tick: one walk serves until the list is next
    /// written to ([`ListStamp`]).
    fn listener_slots(&mut self, stamp: ListStamp) -> Vec<u32> {
        let mut slots = std::mem::take(&mut self.sculk.listeners);
        // Taken: an event a listener posts while it hears this one finds none
        // and walks the list itself.
        if self.sculk.listeners_of.take() != Some(stamp) {
            slots.clear();
            slots.extend(
                self.mobs
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| matches!(m.species(), Species::Warden | Species::Allay))
                    .map(|(i, _)| i as u32),
            );
        }
        slots
    }
    /// The context with the saved identities of its source and owner, as
    /// `VibrationInfo`'s constructor takes them from the entities when the
    /// event is heard. Only what the context already names is filled.
    fn with_vibration_uuids(&self, mut ctx: Context) -> Context {
        if ctx.source_uuid.is_none() {
            ctx.source_uuid = self.vibration_uuid(ctx.source.and_then(|source| source.actor()));
        }
        if ctx.owner_uuid.is_none() {
            ctx.owner_uuid = self.vibration_uuid(ctx.owner);
        }
        ctx
    }
    /// The saved UUID of a vibration's mob through the save layer's
    /// `save_who_uuid`, and a served player's own in their turn, which tells
    /// the shrieker whose tracker to warn (`shriek_player`). The game's own
    /// player stays `None`.
    fn vibration_uuid(&self, who: Option<Who>) -> Option<[i32; 4]> {
        match who {
            Some(who @ Who::Mob(_)) => self.save_who_uuid(who),
            Some(Who::Player) => self
                .current_sculk_player_uuid()
                .map(horizon_client::lan::playerdata::uuid_ints),
            None => None,
        }
    }
    /// The mob at `index` hears a game event, if it is a warden or an allay.
    fn mob_listen(&mut self, index: usize, event: &'static str, pos: [f64; 3], ctx: &Context) {
        if self.mobs[index].species() == Species::Warden && self.mobs[index].alive() {
            self.warden_listen(index, event, pos, ctx);
        }
        if self.mobs[index].species() == Species::Allay && self.mobs[index].alive() {
            self.allay_listen(index, event, pos, ctx);
            // Allay.JukeboxListener, its own listener beside the vibrations'.
            let playing = match event {
                "minecraft:jukebox_play" => Some(true),
                "minecraft:jukebox_stop_play" => Some(false),
                _ => None,
            };
            let m = &mut self.mobs[index];
            if let Some(playing) = playing
                && allay::hears_jukebox(m, pos)
            {
                let at = pos.map(|v| v.floor() as i32);
                allay::set_jukebox_playing(m, at, playing);
            }
        }
    }
    /// A game event at a block (`Level.gameEvent(source, event, pos)`).
    pub(super) fn post_block_game_event(
        &mut self,
        event: &'static str,
        pos: [i32; 3],
        who: Option<Who>,
        state: Option<BlockStateId>,
    ) {
        let ctx = self.who_context(who, state);
        self.post_game_event(event, center((pos[0], pos[1], pos[2])), ctx);
    }
    /// `LivingEntity.actuallyHurt`'s damage vibration, heard as the hit lands;
    /// the end-of-tick scan then knows this hit was posted.
    pub(super) fn mob_damage_event(&mut self, id: u32) {
        if let Some(count) = self
            .mob_index
            .get(&self.mobs, id)
            .map(|m| m.combat.damage_count())
        {
            self.sculk.damaged.insert(id, count);
        }
        self.post_entity_event("minecraft:entity_damage", Who::Mob(id));
    }
    /// A game event of an entity at its position.
    pub(super) fn post_entity_event(&mut self, event: &'static str, who: Who) {
        let at = match who {
            Who::Player => self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]),
            Who::Mob(id) => self.mob_slot(id).map(|i| {
                let p = self.mobs[i].position;
                [p.x, p.y, p.z]
            }),
        };
        if let Some(at) = at {
            self.post_game_event_with(event, at, |g| g.who_context(Some(who), None));
        }
    }
    /// `Entity.gameEvent` of the ender dragon, a living entity kept outside
    /// `mobs`: `GameEvent.Context.of(dragon)` with no block state.
    pub(in crate::game) fn post_dragon_event(
        &mut self,
        event: &'static str,
        id: u32,
        at: [f64; 3],
    ) {
        let ctx = Context {
            source: Some(EventSource::Entity(id)),
            living: true,
            ..Context::default()
        };
        self.post_game_event(event, at, ctx);
    }
    /// `LevelEvent::GameEvent` from the block behaviour library. The acting player is its
    /// source unless vanilla posts it with none: a lever-powered note block's
    /// `NoteBlock.neighborChanged` plays `playNote(null, …)`, so a shrieker doesn't
    /// shriek and a warden gains no anger (#20789).
    pub(super) fn sculk_level_event(
        &mut self,
        pos: BlockPos,
        event: &'static str,
        state: Option<BlockStateId>,
        sourceless: bool,
    ) {
        let source = if sourceless { None } else { self.sculk.actor };
        match source {
            // A non-living cause (an item or projectile a mod named as breaker)
            // keeps its full entity source, as `post_contextual_game_event` posts it.
            Some(EventSource::Entity(id)) => {
                let ctx = self.entity_event_context(id, state);
                self.post_game_event(event, center((pos.x, pos.y, pos.z)), ctx);
            }
            living => self.post_block_game_event(
                event,
                [pos.x, pos.y, pos.z],
                living.and_then(EventSource::actor),
                state,
            ),
        }
    }

    fn occluded(&self, origin: [f64; 3], dest: [f64; 3]) -> bool {
        sculk::is_occluded(origin, dest, |p| {
            self.state_is(&self.sculk.tables.occludes, self.world.block(p.x, p.y, p.z))
        })
    }
    fn vibration_event(
        &self,
        listener: sculk::Listener,
        event: &'static str,
    ) -> sculk::VibrationEvent {
        listener.bind(
            event,
            self.world_tables
                .as_ref()
                .and_then(|tables| tables.pack_tags.get("game_event")),
        )
    }
    /// `VibrationSystem.Listener.handleGameEvent` for a sculk block.
    /// A tag match still has to pass `SculkSensorBlockEntity.VibrationUser.canReceiveVibration`
    /// (own placement, frequency and sensor state).
    fn sculk_listen(
        &mut self,
        key: (i32, i32, i32),
        event: &'static str,
        pos: [f64; 3],
        ctx: &Context,
    ) {
        let Some(entity) = self.sculk_entity(key) else {
            let stored = self.world.block_entities.stored(key);
            self.sculk.index.remove(&stored);
            return;
        };
        let (kind, radius, busy) = (
            entity.kind,
            entity.listener_radius(),
            entity.vibration.current.is_some(),
        );
        if kind == SculkKind::Catalyst || busy {
            return;
        }
        let source_block = block_of(pos);
        if dist_sqr(source_block, key) > i64::from(radius * radius) {
            return;
        }
        let listener = match kind {
            SculkKind::Shrieker => sculk::Listener::Shrieker,
            _ => sculk::Listener::Sensor,
        };
        let vibration = self.vibration_event(listener, event);
        // VibrationSystem.User.isValidVibration: a player sneaking past a
        // sensor, whose step it ignores, is AVOID_VIBRATION (sensors only;
        // a shrieker cannot trigger it).
        if matches!(listener, sculk::Listener::Sensor) && vibration.avoided(ctx) {
            self.trigger_player("minecraft:avoid_vibration");
        }
        if !vibration.valid(ctx) {
            return;
        }
        let state = self.world.block(key.0, key.1, key.2);
        let can_receive = match kind {
            SculkKind::Sensor | SculkKind::Calibrated => {
                // The sensor does not hear its own placement or removal.
                let own = source_block == [key.0, key.1, key.2]
                    && matches!(event, "minecraft:block_destroy" | "minecraft:block_place");
                let frequency = self.mob_maps().vibration_frequency(event);
                let calibrated_out = kind == SculkKind::Calibrated && {
                    let back = self.calibrated_signal(key);
                    back != 0 && frequency != back
                };
                !own && !calibrated_out
                    && frequency != 0
                    && self.res.behaviours().sculk_sensor_can_activate(state)
            }
            SculkKind::Shrieker => !self.shrieker_shrieking(state) && ctx.player,
            SculkKind::Catalyst => false,
        };
        if !can_receive {
            return;
        }
        let dest = center(key);
        if self.occluded(pos, dest) {
            return;
        }
        let distance = {
            let d = [pos[0] - dest[0], pos[1] - dest[1], pos[2] - dest[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32
        };
        let time = self.world.game_time;
        // Kept in the listener's stored frame, where it is received: heard through an alias, the
        // source moves by the same whole chunks the listener does.
        let stored = self.world.block_entities.stored(key);
        let pos = [
            pos[0] + f64::from(stored.0 - key.0),
            pos[1],
            pos[2] + f64::from(stored.2 - key.2),
        ];
        if let Some(entity) = self.sculk_entity(key) {
            entity.vibration.schedule(
                Info {
                    event,
                    distance,
                    pos,
                    source: ctx.source,
                    owner: ctx.owner,
                    source_uuid: ctx.source_uuid,
                    owner_uuid: ctx.owner_uuid,
                },
                time,
            );
        }
    }
    fn calibrated_signal(&mut self, key: (i32, i32, i32)) -> i32 {
        let pos = BlockPos::new(key.0, key.1, key.2);
        let mut value = 0;
        self.with_level(|b, level, ticks| {
            value = b.calibrated_back_signal(level, ticks, pos);
        });
        value
    }
    fn shrieker_shrieking(&self, state: BlockStateId) -> bool {
        self.state_property(state, "shrieking") == Some("true")
    }
    fn state_property(&self, state: BlockStateId, key: &str) -> Option<&str> {
        self.pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get(key))
            .map(String::as_str)
    }

    /// `Warden.VibrationUser`: accept a vibration for the warden at `index`.
    fn warden_listen(&mut self, index: usize, event: &'static str, pos: [f64; 3], ctx: &Context) {
        // Warden.VibrationUser.canReceiveVibration: ignore a vibration whose
        // source block is outside the world border.
        let src = [pos[0].floor() as i32, pos[2].floor() as i32];
        if !self
            .border
            .geometry()
            .is_within_bounds(f64::from(src[0]), f64::from(src[1]), 0.0)
        {
            return;
        }
        let now = self.world.game_time;
        // `Warden.canTargetEntity` on the source: its box within the border
        // (an armor stand has no player or mob actor, so it is refused in
        // `heard_by` itself).
        let geometry = self.border.geometry();
        let source_in_border = match ctx.source.and_then(|s| s.actor()) {
            Some(Who::Player) => self
                .player
                .as_ref()
                .is_some_and(|p| warden_brain::box_within_border(Some(geometry), p.bounds())),
            // A mob out of the list (an exploding creeper) has no box to
            // look up here: `explode_event` already applied this border
            // half to the carried bounds, in the `targetable` it restored.
            Some(Who::Mob(id)) => self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .is_none_or(|m| warden_brain::box_within_border(Some(geometry), m.bounds())),
            None => true,
        };
        let ctx = warden_brain::heard_by(
            *ctx,
            &self.mob_teams(),
            self.mobs[index].id,
            source_in_border,
        );
        let (occludes, world) = (&self.sculk.tables.occludes, &self.world);
        let vibration = self.vibration_event(sculk::Listener::Warden, event);
        let avoided = warden::listen(
            &mut self.mobs[index],
            now,
            vibration,
            pos,
            &ctx,
            Some(geometry),
            |a, b| {
                sculk::is_occluded(a, b, |p| {
                    let state = world.block(p.x, p.y, p.z);
                    occludes.get(state.0 as usize).copied().unwrap_or(false)
                })
            },
        );
        if avoided {
            self.trigger_player("minecraft:avoid_vibration");
        }
    }

    /// `VibrationSystem.Listener.handleGameEvent` for the allay at `index`
    /// (`Allay.VibrationUser`).
    fn allay_listen(&mut self, index: usize, event: &'static str, pos: [f64; 3], ctx: &Context) {
        let now = self.world.game_time;
        let (occludes, world) = (&self.sculk.tables.occludes, &self.world);
        let dimension = self.dim.id();
        let vibration = self.vibration_event(sculk::Listener::Allay, event);
        allay::listen(
            &mut self.mobs[index],
            now,
            vibration,
            pos,
            ctx,
            dimension,
            |a, b| {
                sculk::is_occluded(a, b, |p| {
                    let state = world.block(p.x, p.y, p.z);
                    occludes.get(state.0 as usize).copied().unwrap_or(false)
                })
            },
        );
    }

    // ---- ticking ----

    /// The entity phase of a tick for sculk: the game's own player's warden
    /// spawn tracker (`ServerPlayer.tick`; served players tick theirs in
    /// `tick_guests`), and the events of entities standing on and moving over
    /// blocks.
    pub(super) fn tick_sculk_entities(&mut self) {
        self.sculk.ticks = self.sculk.ticks.wrapping_add(1);
        // Its steps as spans for `horizon-report` (nothing is read while spans are off).
        let mut laps = horizon_client::spans::laps();
        self.sculk_prepare();
        laps.lap("sculk_prepare");
        self.tick_warden_tracker();
        self.tick_darkness_blend();
        laps.lap("sculk_wardens");
        // Idle fast path (#14221): with no sculk block listener loaded, no
        // warden or allay to hear a vibration and no mod subscribed to
        // game events, the step/entity-event passes over every mob can
        // only track counters nobody observes. The tracker and darkness
        // above still tick (they are the player's own state, and a saved
        // warning must decay on schedule). Becoming active again primes
        // the trackers from the entities' own movement counters, so
        // nothing from the idle stretch replays.
        if self.sculk_no_listeners() {
            self.sculk_idle_entity_tick();
            laps.lap("sculk_step_on");
            laps.lap("sculk_entity_events");
            return;
        }
        // Fallback for a listener that appeared during the entity tick
        // itself (after the start-of-tick priming in `tick_world`): the
        // baselines are post-move, so that one tick's steps/hits for
        // already-ticked entities are folded into the baseline instead
        // of replayed afterwards. Everything from the next tick on is
        // tracked normally; a listener present at tick start is primed
        // pre-move (see `sculk_prime_if_listening`) and loses nothing.
        if !self.sculk.trackers_primed {
            self.sculk_prime_entity_trackers();
            self.sculk.trackers_primed = true;
        }
        self.sculk_step_on();
        laps.lap("sculk_step_on");
        self.tick_entity_events();
        laps.lap("sculk_entity_events");
    }
    /// Prime the entity trackers at tick start when a listener is present
    /// (called from `tick_world` before any entity moves): baselines taken
    /// here are start-of-tick state, so the end-of-tick scan still sees —
    /// and posts — this tick's genuine steps, landings, splashes, mounts
    /// and hits. Priming only in `tick_sculk_entities` (after movement)
    /// would baseline those away on the very tick a sensor/warden/allay
    /// first appears between ticks. A remote copy keeps its tracking, as
    /// its events are not posted from here.
    pub(super) fn sculk_prime_if_listening(&mut self) {
        if self.remote.is_none() && !self.sculk.trackers_primed && !self.sculk_no_listeners() {
            self.sculk_prime_entity_trackers();
            self.sculk.trackers_primed = true;
        }
    }
    /// Whether nothing in this level can hear a game event this tick: no
    /// sculk sensor, shrieker or catalyst in the index, no warden or allay
    /// among the mobs, and no mod subscribed to `VanillaGameEvent` (which
    /// hears every event before the vanilla listeners). A remote copy
    /// keeps its tracking, as its events are not posted from here.
    fn sculk_no_listeners(&mut self) -> bool {
        if self.remote.is_some()
            || !self.sculk.index.set.is_empty()
            || mod_api::__private::listened(mod_api::HookId::VanillaGameEvent)
        {
            return false;
        }
        !self
            .mobs
            .iter()
            .any(|m| matches!(m.species(), Species::Warden | Species::Allay))
    }
    /// The idle tick: redstone ore still lights under whoever stands on it
    /// (vanilla `stepOn` needs no listener), the player's health baseline
    /// follows, and every tracker is dropped so the maps cannot grow unbounded
    /// and nothing stale (steps crossed, hits taken, mounts changed) replays
    /// when a listener arrives.
    fn sculk_idle_entity_tick(&mut self) {
        let player = self.player.as_ref().map(|p| {
            (
                [p.position.x, p.position.y, p.position.z],
                p.ground.on_ground,
                p.health.health(),
            )
        });
        if let Some((at, on_ground, health)) = player {
            if on_ground && !self.spectator() && !self.current_staff_vanished() {
                let crouch = self.keys.held(Action::Sneak);
                self.step_on_redstone_ore(at, crouch, true);
            }
            self.sculk.last_health = Some(health);
        }
        self.sculk.steps.clear();
        self.sculk.damaged.clear();
        self.sculk.mounts.clear();
        self.sculk.vehicle_steps.clear();
        self.sculk.trackers_primed = false;
        let ticking = self.entity_ticking_area();
        for i in 0..self.mobs.len() {
            let (id, at, on_ground, alive, carefully) = {
                let m = &self.mobs[i];
                (
                    m.id,
                    [m.position.x, m.position.y, m.position.z],
                    m.on_ground,
                    m.alive(),
                    m.stepping_carefully(),
                )
            };
            if alive
                && on_ground
                && (ticking(at[0].floor() as i32, at[2].floor() as i32)
                    || self.creatures.ticked.contains(&id))
            {
                self.step_on_redstone_ore(at, carefully, false);
            }
        }
        self.item_redstone_steps();
    }
    /// Prime the trackers for the first tick with a listener, from the
    /// counters the entities keep themselves: a mob's and the player's
    /// `moveDist`/`nextStep` (already advanced by their own movement
    /// emission while idle), the hits each mob already took, and the
    /// rides already in place. Vehicles keep no counters of their own,
    /// and `vehicle_steps` swaps with the level (`swap_level` forces a
    /// re-prime on every swap), so only missing vehicles start where
    /// they stand. Clearing existing entries here would reset every cart
    /// and boat to zero travel each time levels alternate.
    /// The idle tick clears those entries. Nothing is posted.
    fn sculk_prime_entity_trackers(&mut self) {
        self.sculk.steps.clear();
        self.sculk.damaged.clear();
        self.sculk.mounts.clear();
        let player = self.player.as_ref().map(|p| {
            (
                [p.position.x, p.position.y, p.position.z],
                p.ground.on_ground,
                p.health.health(),
                p.steps.movement,
                p.steps.next_step,
            )
        });
        if let Some((at, on_ground, health, move_dist, next_step)) = player {
            let in_water = self.in_water_at(at);
            self.sculk.last_health = Some(health);
            self.sculk.steps.insert(
                Who::Player,
                Steps {
                    move_dist,
                    next_step,
                    last: at,
                    on_ground,
                    in_water,
                },
            );
            if let Some(vehicle) = self.riding
                && let Some(at) = self.vehicle_position(vehicle)
            {
                self.sculk.mounts.insert(Who::Player, (vehicle, at));
            }
        }
        for i in 0..self.mobs.len() {
            let (id, at, on_ground, in_water, move_dist, next_step, damaged, mount, alive) = {
                let m = &self.mobs[i];
                (
                    m.id,
                    [m.position.x, m.position.y, m.position.z],
                    m.on_ground,
                    m.fluids.in_water,
                    m.ai.steps.move_dist,
                    m.ai.steps.next_step,
                    m.combat.damage_count(),
                    m.extra.mount,
                    m.alive(),
                )
            };
            if !alive {
                continue;
            }
            self.sculk.steps.insert(
                Who::Mob(id),
                Steps {
                    move_dist,
                    next_step,
                    last: at,
                    on_ground,
                    in_water,
                },
            );
            self.sculk.damaged.insert(id, damaged);
            if let Some(vehicle) = mount
                && let Some(at) = self.vehicle_position(vehicle)
            {
                self.sculk.mounts.insert(Who::Mob(id), (vehicle, at));
            }
        }
        for i in 0..self.carts.len() {
            let c = &self.carts[i];
            self.sculk.vehicle_steps.entry(c.id).or_insert(Steps {
                move_dist: 0.0,
                next_step: 1.0,
                last: [c.position.x, c.position.y, c.position.z],
                on_ground: c.on_ground,
                in_water: c.in_water,
            });
        }
        for i in 0..self.boats.len() {
            let b = &self.boats[i];
            self.sculk.vehicle_steps.entry(b.id).or_insert(Steps {
                move_dist: 0.0,
                next_step: 1.0,
                last: [b.position.x, b.position.y, b.position.z],
                on_ground: b.on_ground,
                in_water: b.in_liquid(),
            });
        }
    }
    /// The block entity phase for sculk: vibration tickers and catalysts, in
    /// the order the block entities were added (`Level.tickBlockEntities`).
    pub(super) fn tick_sculk_blocks(&mut self) -> Result<()> {
        self.sculk_prepare();
        self.sculk_sync_index();
        // `ServerLevel.shouldTickBlocksAt` in a block-ticking chunk, from
        // every player's tickets (`update_chunk_tickets`), once the chunk is
        // lit: asked once per chunk, as the sensors share few chunks. Nothing
        // a sculk tick does loads, unloads or lights a chunk or moves a ticket.
        let levels = self.tickets.levels();
        let chunks = &self.world.chunks;
        let pending = &self.world.entities_pending;
        let mut ticking = FxHashMap::<(i32, i32), bool>::default();
        let mut ticks = |cx: i32, cz: i32| {
            *ticking.entry((cx, cz)).or_insert_with(|| {
                levels.block_ticking(cx, cz) && chunks.get(&(cx, cz)).is_some_and(|c| c.lit)
            })
        };
        // The ticking ones in the index's order, with whether the chunks
        // around them tick too. Most sensors and catalysts wait for a
        // vibration or a death: their tick would change nothing, so they
        // are passed over here (a vibration scheduled during these ticks is
        // chosen on the next tick at the earliest, as in vanilla).
        let entities = &self.world.block_entities;
        let due: Vec<((i32, i32, i32), bool)> = self
            .sculk
            .index
            .iter()
            .filter_map(|&key| {
                let (cx, cz) = (key.0 >> 4, key.2 >> 4);
                // `LevelChunk.isTicking`: inside the world border first,
                // then its own chunk's entities loaded too.
                if !self
                    .border
                    .geometry()
                    .is_within_bounds(f64::from(key.0), f64::from(key.2), 0.0)
                    || !ticks(cx, cz)
                    || pending.contains(&(cx, cz))
                    || matches!(entities.get(&key), Some(BlockEntity::Sculk(e)) if e.idle())
                {
                    return None;
                }
                let adjacent = (-1..=1).all(|dx| (-1..=1).all(|dz| ticks(cx + dx, cz + dz)));
                Some((key, adjacent))
            })
            .collect();
        for (key, adjacent) in due {
            self.tick_sculk_block(key, adjacent)?;
        }
        Ok(())
    }
    fn tick_sculk_block(&mut self, key: (i32, i32, i32), adjacent: bool) -> Result<()> {
        // A mod block's sculk template (a catalyst spreading, a sensor's vibrations) is the
        // template's own: it waits while the block's mod is off.
        let state = self.world.block(key.0, key.1, key.2);
        if self.native_authoritative()
            && crate::game::code_block_owners::suppressed(&self.pack.assets.registry, state)
        {
            return Ok(());
        }
        let time = self.world.game_time;
        let Some(entity) = self.sculk_entity(key) else {
            let stored = self.world.block_entities.stored(key);
            self.sculk.index.remove(&stored);
            return Ok(());
        };
        match entity.kind {
            SculkKind::Catalyst => {
                // SculkCatalystBlockEntity.serverTick.
                let mut spreader = std::mem::take(&mut entity.spreader);
                if !spreader.cursors.is_empty() {
                    let origin = BlockPos::new(key.0, key.1, key.2);
                    self.with_level(|b, level, ticks| {
                        b.sculk_update_cursors(level, ticks, &mut spreader, origin, true);
                    });
                    self.process_level_events()?;
                }
                if let Some(e) = self.sculk_entity(key) {
                    // Cursors added while spreading keep their place.
                    let added = std::mem::take(&mut e.spreader);
                    e.spreader = spreader;
                    for c in added.cursors {
                        e.spreader.add_cursor(c);
                    }
                }
            }
            SculkKind::Sensor | SculkKind::Calibrated | SculkKind::Shrieker => {
                let mut tick = entity
                    .vibration
                    .tick(time, adjacent, true, |d| d.floor() as i32);
                // Heard in the listener's stored frame; the particle, the click and the shriek
                // are at its alias nearest the players.
                let stored = key;
                let key = self.in_view(&self.alias_viewers(), stored);
                for info in [
                    tick.started.as_mut().map(|(info, _)| info),
                    tick.resumed.as_mut().map(|(info, _)| info),
                    tick.received.as_mut(),
                ]
                .into_iter()
                .flatten()
                {
                    info.pos[0] += f64::from(key.0 - stored.0);
                    info.pos[2] += f64::from(key.2 - stored.2);
                }
                if let Some((info, travel)) = tick.started {
                    let source = PositionSource::Block([key.0, key.1, key.2]);
                    self.vibration_particle(source, info.pos, center(key), travel);
                }
                if let Some((info, travel)) = tick.resumed {
                    let source = PositionSource::Block([key.0, key.1, key.2]);
                    let dest = center(key);
                    let initial = info.distance.floor() as i32;
                    // `tryReloadVibrationParticle` works in doubles.
                    let alpha = if initial > 0 {
                        1.0 - f64::from(travel) / f64::from(initial)
                    } else {
                        0.0
                    };
                    let current_pos = [
                        info.pos[0] + (dest[0] - info.pos[0]) * alpha,
                        info.pos[1] + (dest[1] - info.pos[1]) * alpha,
                        info.pos[2] + (dest[2] - info.pos[2]) * alpha,
                    ];
                    self.vibration_particle(source, current_pos, dest, travel);
                }
                if let Some(info) = tick.received {
                    self.sculk_receive(key, info)?;
                }
            }
        }
        Ok(())
    }

    // ---- sensors ----

    /// `onReceiveVibration` of a sensor or a shrieker.
    fn sculk_receive(&mut self, key: (i32, i32, i32), info: Info) -> Result<()> {
        let Some(entity) = self.sculk_entity(key) else {
            return Ok(());
        };
        let (kind, radius) = (entity.kind, entity.listener_radius());
        let origin = block_of(info.pos);
        let distance = (dist_sqr(origin, key) as f64).sqrt() as f32;
        let block = match kind {
            SculkKind::Sensor => "minecraft:sculk_sensor",
            SculkKind::Calibrated => "minecraft:calibrated_sculk_sensor",
            SculkKind::Shrieker => "minecraft:sculk_shrieker",
            SculkKind::Catalyst => "minecraft:sculk_catalyst",
        };
        let mut cancel = false;
        self.native_block_receive_game(
            self.dim.id(),
            [key.0, key.1, key.2],
            block,
            info.event,
            &mut cancel,
        );
        if cancel {
            return Ok(());
        }
        match kind {
            SculkKind::Sensor | SculkKind::Calibrated => {
                let state = self.world.block(key.0, key.1, key.2);
                if self.res.behaviours().sculk_sensor_can_activate(state) {
                    let frequency = self.mob_maps().vibration_frequency(info.event);
                    if let Some(e) = self.sculk_entity(key) {
                        e.last_frequency = frequency;
                    }
                    let power = sculk::redstone_strength(distance, radius);
                    self.activate_sensor_by(key, info, power, frequency)?;
                }
            }
            SculkKind::Shrieker => {
                // tryGetPlayer: the projectile's owner, else the source.
                let player = match info.owner {
                    Some(owner) => self.shriek_player(owner, info.owner_uuid),
                    None => info
                        .source
                        .and_then(EventSource::actor)
                        .and_then(|source| self.shriek_player(source, info.source_uuid)),
                };
                self.try_shriek_by(key, player)?;
            }
            SculkKind::Catalyst => {}
        }
        Ok(())
    }
    /// `SculkShriekerBlockEntity.tryGetPlayer`'s
    /// `getControllingPassenger() instanceof ServerPlayer`: a mob counts as a
    /// player only while one steers it (a saddled mount, a pig or strider whose
    /// rider holds its stick), not for a rider on a llama, an unsaddled horse or
    /// a pig without a carrot on a stick.
    fn rides_player(&self, who: Option<Who>) -> bool {
        matches!(who, Some(Who::Mob(id)) if self.mobs.iter().any(|m| m.id == id && equine::controlled(m)))
    }
    /// `SculkShriekerBlockEntity.tryGetPlayer(entity)`: the player `who` is,
    /// or rides, by whose tracker the shriek warns. A served player's events
    /// keep their UUID (`vibration_uuid`); a ridden mob's rider is the player
    /// in place or the served player on it.
    fn shriek_player(&self, who: Who, uuid: Option<[i32; 4]>) -> Option<ShriekPlayer> {
        let guests = self
            .lan
            .as_ref()
            .map_or(&[][..], |host| host.hub.guests.as_slice());
        match who {
            Who::Player => Some(match uuid.map(horizon_client::lan::playerdata::ints_uuid) {
                Some(uuid) if self.lan_acting_uuid != Some(uuid) => guests
                    .iter()
                    .find(|g| g.uuid == uuid)
                    .map_or(ShriekPlayer::Gone, |g| ShriekPlayer::Guest(g.conn)),
                _ => ShriekPlayer::InPlace,
            }),
            Who::Mob(id) if self.rides_player(Some(who)) => Some(
                guests
                    .iter()
                    .find(|g| g.vehicle == Some(id))
                    .filter(|_| self.riding != Some(id))
                    .map_or(ShriekPlayer::InPlace, |g| ShriekPlayer::Guest(g.conn)),
            ),
            Who::Mob(_) => None,
        }
    }
    /// `SculkSensorBlock.activate`.
    ///
    /// The vibration's entity is the source of the events it sets off, so a
    /// projectile's owner rides along with them as well (`new VibrationInfo`
    /// takes `getProjectileOwner` from it again).
    fn activate_sensor(
        &mut self,
        key: (i32, i32, i32),
        source: Option<EventSource>,
        owner: Option<Who>,
        power: i32,
        frequency: i32,
    ) -> Result<()> {
        let pos = BlockPos::new(key.0, key.1, key.2);
        let state = self.world.block(key.0, key.1, key.2);
        let default = if self.kind_of_state(state.0) == KIND_CALIBRATED {
            CALIBRATED_ACTIVE_TICKS
        } else {
            SENSOR_ACTIVE_TICKS
        };
        let mut active_ticks = None;
        self.native_sculk_pulse_length("sensor_active", default, &mut active_ticks);
        self.with_level(|b, level, ticks| {
            b.sculk_sensor_activate(level, ticks, pos, power, active_ticks)
        });
        self.process_level_events()?;
        // tryResonateVibration.
        if (1..=15).contains(&frequency) {
            for direction in Direction::ALL {
                let n = direction.normal();
                let relative = (key.0 + n[0], key.1 + n[1], key.2 + n[2]);
                let state = self.world.block(relative.0, relative.1, relative.2);
                if self.state_is(&self.sculk.tables.resonator, state) {
                    let ctx = self.relay_context(source, Some(state));
                    let ctx = self.with_projectile_owner(ctx, owner);
                    self.post_game_event(
                        sculk::RESONANCE[frequency as usize - 1],
                        center(relative),
                        ctx,
                    );
                    self.audio.play(
                        "minecraft:block.amethyst_block.resonate",
                        Some(center(relative)),
                        1.0,
                        sculk::resonance_pitch(frequency),
                    );
                }
            }
        }
        let ctx = self.relay_context(source, None);
        let ctx = self.with_projectile_owner(ctx, owner);
        self.post_game_event(sculk::TENDRILS_CLICKING, center(key), ctx);
        self.with_level(|b, level, ticks| b.sculk_sensor_click(level, ticks, pos));
        self.process_level_events()
    }
    /// `activate(sourceEntity, ...)` for a vibration the sensor heard:
    /// [`Self::activate_sensor`], whose relayed events keep the source as
    /// `heard` names it (`relay_context`): a served player's UUID after their
    /// turn, a projectile's owner.
    fn activate_sensor_by(
        &mut self,
        key: (i32, i32, i32),
        heard: Info,
        power: i32,
        frequency: i32,
    ) -> Result<()> {
        let outer = self.sculk.heard.replace(heard);
        let activated = self.activate_sensor(key, heard.source, heard.owner, power, frequency);
        self.sculk.heard = outer;
        activated
    }
    /// The context of an event a sensor relays from `source`
    /// (`GameEvent.Context.of(sourceEntity, state)`), still naming the source
    /// the vibration was heard from when `activate_sensor_by` activates for it
    /// (`sculk::relayed_context`).
    fn relay_context(
        &mut self,
        source: Option<EventSource>,
        state: Option<BlockStateId>,
    ) -> Context {
        let ctx = self.event_source_context(source, state);
        match self.sculk.heard.filter(|heard| heard.source == source) {
            Some(heard) => {
                let owner_is_player =
                    heard.owner == Some(Who::Player) || self.rides_player(heard.owner);
                sculk::relayed_context(ctx, &heard, owner_is_player)
            }
            None => ctx,
        }
    }
    /// `SculkSensorBlock.stepOn` and `SculkShriekerBlock.stepOn`: standing on
    /// them is heard (or seen) every tick. `Entity.applyEffectsFromBlocks`
    /// calls `stepOn` for every grounded entity it is called for, not only
    /// for the living: `ItemEntity.tick`, `ExperienceOrb.tick` and
    /// `PrimedTnt.tick` too, and an armor stand's `LivingEntity.aiStep` while
    /// it has physics (`ArmorStand.hasPhysics`). Those tick only in
    /// entity-ticking chunks.
    fn sculk_step_on(&mut self) {
        if self.sculk.index.set.is_empty() {
            return;
        }
        self.sculk_step_on_player();
        let mut standing = std::mem::take(&mut self.sculk.standing_scratch);
        standing.clear();
        for m in &self.mobs {
            if m.alive() && m.on_ground {
                standing.push(Standing::of(Who::Mob(m.id).into(), m.position));
            }
        }
        let ticking = self.entity_ticking_area();
        let ticks_at = |p: Vec3| ticking(p.x.floor() as i32, p.z.floor() as i32);
        for i in self
            .dropped
            .iter()
            .filter(|i| i.on_ground && ticks_at(i.position))
        {
            standing.push(Standing {
                thrower: i.thrower,
                step: self.legacy_on_pos(i.position, i.support.supporting_block),
                ..Standing::of(EventSource::Entity(i.id), i.position)
            });
        }
        for o in self
            .orbs
            .iter()
            .filter(|o| o.on_ground && ticks_at(o.position))
        {
            standing.push(Standing {
                step: self.legacy_on_pos(o.position, o.support.supporting_block),
                ..Standing::of(EventSource::Entity(o.id), o.position)
            });
        }
        for t in self
            .tnts
            .iter()
            .filter(|t| t.on_ground && ticks_at(t.position))
        {
            standing.push(Standing {
                step: self.legacy_on_pos(t.position, t.support.supporting_block),
                ..Standing::of(EventSource::Entity(t.id), t.position)
            });
        }
        for a in self
            .armor_stands
            .iter()
            .filter(|a| !a.marker && !a.no_gravity && a.on_ground && ticks_at(a.position))
        {
            standing.push(Standing::of(EventSource::Entity(a.id), a.position));
        }
        self.sculk_stand_on(&standing);
        standing.clear();
        self.sculk.standing_scratch = standing;
    }
    /// `stepOn` for the player in place: the host, or a guest swapped in
    /// (`guest_server_tick`), as a server has no player of its own.
    pub(super) fn sculk_step_on_player(&mut self) {
        if self.sculk.index.set.is_empty() || self.current_staff_vanished() {
            return;
        }
        if let Some(p) = self.player.as_ref()
            && p.ground.on_ground
        {
            self.sculk_stand_on(&[Standing::of(EventSource::Player, p.position)]);
        }
    }
    fn sculk_stand_on(&mut self, standing: &[Standing]) {
        for &Standing {
            source,
            thrower,
            at,
            step,
        } in standing
        {
            let key = (step.x, step.y, step.z);
            // The listener index is kept by stored position; `key` is where the entity stands.
            if !self
                .sculk
                .index
                .contains(&self.world.block_entities.stored(key))
            {
                continue;
            }
            let state = self.world.block(key.0, key.1, key.2);
            let who = source.actor();
            let is_warden = matches!(who, Some(Who::Mob(id))
                if self.mobs.iter().any(|m| m.id == id && m.species() == Species::Warden));
            match self.kind_of_state(state.0) {
                KIND_SENSOR | KIND_CALIBRATED => {
                    if is_warden || !self.res.behaviours().sculk_sensor_can_activate(state) {
                        continue;
                    }
                    let calibrated = self.kind_of_state(state.0) == KIND_CALIBRATED;
                    if calibrated {
                        let back = self.calibrated_signal(key);
                        if back != 0 && back != 1 {
                            continue;
                        }
                    }
                    let dest = center(key);
                    let d = [at[0] - dest[0], at[1] - dest[1], at[2] - dest[2]];
                    let distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32;
                    let time = self.world.game_time;
                    let source_uuid = self.vibration_uuid(who);
                    // Kept in the sensor's stored frame, as `sculk_listen` keeps what it hears.
                    let stored = self.world.block_entities.stored(key);
                    let pos = [
                        at[0] + f64::from(stored.0 - key.0),
                        at[1],
                        at[2] + f64::from(stored.2 - key.2),
                    ];
                    if let Some(e) = self.sculk_entity(key) {
                        // forceScheduleVibration: no isValidVibration, so a
                        // wool item or a dampening entity is heard too.
                        e.vibration.schedule(
                            Info {
                                event: "minecraft:step",
                                distance,
                                pos,
                                source: Some(source),
                                owner: None,
                                source_uuid,
                                owner_uuid: None,
                            },
                            time,
                        );
                    }
                }
                KIND_SHRIEKER => match (who, thrower) {
                    // SculkShriekerBlockEntity.tryGetPlayer: the player, the
                    // player riding a mob, or the player who threw an item,
                    // warning with that player's own tracker.
                    (Some(who), _) => {
                        let player = self.shriek_player(who, None);
                        let _ = self.try_shriek_by(key, player);
                    }
                    (None, Some(uuid)) => {
                        let player = self.shriek_player(Who::Player, Some(uuid));
                        let _ = self.try_shriek_by(key, player);
                    }
                    (None, None) => {}
                },
                _ => {}
            }
        }
    }

    // ---- shriekers ----

    fn can_respond(&self, state: BlockStateId) -> bool {
        use horizon_world::food::Difficulty;
        self.state_property(state, "can_summon") == Some("true")
            && self.world.health_rules.difficulty != Difficulty::Peaceful
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPAWN_WARDENS)
    }
    /// `tryShriek(level, player)`: [`Self::try_shriek`], warning with the
    /// tracker of `player` (none: not a player, and nothing happens).
    fn try_shriek_by(&mut self, key: (i32, i32, i32), player: Option<ShriekPlayer>) -> Result<()> {
        self.sculk.shrieker = player.unwrap_or_default();
        let shrieked = self.try_shriek(key, player.is_some());
        self.sculk.shrieker = ShriekPlayer::InPlace;
        shrieked
    }
    /// `SculkShriekerBlockEntity.tryShriek`.
    fn try_shriek(&mut self, key: (i32, i32, i32), by_player: bool) -> Result<()> {
        if !by_player {
            return Ok(());
        }
        let state = self.world.block(key.0, key.1, key.2);
        if self.shrieker_shrieking(state) {
            return Ok(());
        }
        if let Some(e) = self.sculk_entity(key) {
            e.warning_level = 0;
        }
        if !self.can_respond(state) || self.try_to_warn(key) {
            self.shriek(key)?;
        }
        Ok(())
    }
    /// The level's players a shriek may warn (`level.getPlayers`), each with
    /// the tracker of their own and where it is kept: the player in place,
    /// the served players resting in this level, and the trigger wherever
    /// they are (a new tracker for one out of reach).
    fn warned_players(&self, trigger: ShriekPlayer) -> (Vec<sculk::WarnedPlayer>, Vec<Kept>) {
        let mut players = Vec::new();
        let mut kept = Vec::new();
        if let Some(p) = self.player.as_ref()
            && (!self.lan_acting_fake || trigger == ShriekPlayer::InPlace)
        {
            players.push(sculk::WarnedPlayer {
                position: [p.position.x, p.position.y, p.position.z],
                spectator: self.spectator(),
                alive: !p.health.dead_or_dying(),
                trigger: trigger == ShriekPlayer::InPlace,
                tracker: self.sculk.tracker,
            });
            kept.push(Kept::InPlace);
        }
        if let Some(host) = self.lan.as_ref() {
            for (i, g) in host.hub.guests.iter().enumerate() {
                // A record whose turn is running holds another player's tracker.
                if self.lan_guest_swaps.contains(&g.conn) {
                    continue;
                }
                let triggered = trigger == ShriekPlayer::Guest(g.conn);
                if triggered || (g.participates_in_player_simulation() && host.hub.here(g)) {
                    players.push(sculk::WarnedPlayer {
                        position: g.position,
                        spectator: g.spectator(),
                        alive: !g.dead && g.health > 0.0,
                        trigger: triggered,
                        tracker: g.warden,
                    });
                    kept.push(Kept::Guest(i));
                }
            }
        }
        if !players.iter().any(|p| p.trigger) {
            players.push(sculk::WarnedPlayer {
                position: [0.0; 3],
                spectator: false,
                alive: false,
                trigger: true,
                tracker: WardenSpawnTracker::default(),
            });
            kept.push(Kept::Gone);
        }
        (players, kept)
    }
    /// `WardenSpawnTracker.tryWarn(level, pos, player)`: the players near the
    /// shrieker and the one who set it off (`sculk.shrieker`) share the highest
    /// of their own trackers, raised once (`sculk::try_warn_nearby`); the
    /// others keep theirs.
    fn try_to_warn(&mut self, key: (i32, i32, i32)) -> bool {
        let c = center(key);
        let warden_nearby = self.mobs.iter().any(|m| {
            m.species() == Species::Warden
                && m.alive()
                && (m.position.x - c[0]).abs() < 24.0
                && (m.position.y + f64::from(m.height()) / 2.0 - c[1]).abs() < 24.0
                && (m.position.z - c[2]).abs() < 24.0
        });
        let trigger = match self.sculk.shrieker {
            // The acting guest's tracker is the one in place, not in their record.
            ShriekPlayer::Guest(conn) if self.lan_acting == Some(conn) => ShriekPlayer::InPlace,
            // A server has no player of its own.
            ShriekPlayer::InPlace if self.player.is_none() => ShriekPlayer::Gone,
            other => other,
        };
        let (mut players, kept) = self.warned_players(trigger);
        let level = sculk::try_warn_nearby(c, &mut players, warden_nearby);
        if level.is_some() {
            for (player, place) in players.iter().zip(kept) {
                match place {
                    Kept::InPlace => self.sculk.tracker = player.tracker,
                    Kept::Guest(i) => {
                        if let Some(tracker) = self
                            .lan
                            .as_mut()
                            .and_then(|host| host.hub.guests.warden_mut(i))
                        {
                            *tracker = player.tracker;
                        }
                    }
                    Kept::Gone => {}
                }
            }
        }
        match level {
            Some(level) => {
                if let Some(e) = self.sculk_entity(key) {
                    e.warning_level = level;
                }
                true
            }
            None => false,
        }
    }
    /// `SculkShriekerBlockEntity.shriek`.
    fn shriek(&mut self, key: (i32, i32, i32)) -> Result<()> {
        let pos = BlockPos::new(key.0, key.1, key.2);
        let mut shriek_ticks = None;
        self.native_sculk_pulse_length("shrieker", SHRIEKING_TICKS, &mut shriek_ticks);
        self.with_level(|b, level, ticks| b.sculk_shrieker_shriek(level, ticks, pos, shriek_ticks));
        self.process_level_events()?;
        let ctx = self.player_context(None);
        self.post_game_event(sculk::SHRIEK, center(key), ctx);
        Ok(())
    }
    /// The shriek ended (or the block went away while shrieking).
    pub(super) fn shrieker_respond(
        &mut self,
        key: (i32, i32, i32),
        state: BlockStateId,
        warning: i32,
    ) {
        if !(self.can_respond(state) && warning > 0) {
            return;
        }
        if !self.try_summon_warden(key, warning) {
            self.warden_reply_sound(key, warning);
        }
        // `SculkShriekerBlockEntity.shriek`: the source is null.
        self.apply_darkness(center(key), 40.0, None);
    }
    /// A `shrieker_respond` block event.
    pub(super) fn shrieker_block_event(&mut self, pos: BlockPos, state: BlockStateId) {
        let key = (pos.x, pos.y, pos.z);
        let warning = self.sculk_entity(key).map_or(0, |e| e.warning_level);
        self.shrieker_respond(key, state, warning);
    }
    fn warden_reply_sound(&mut self, key: (i32, i32, i32), warning: i32) {
        let sound = match warning {
            1 => "minecraft:entity.warden.nearby_close",
            2 => "minecraft:entity.warden.nearby_closer",
            3 => "minecraft:entity.warden.nearby_closest",
            4 => "minecraft:entity.warden.listening_angry",
            _ => return,
        };
        let r = &mut self.world.random;
        let mut offset = |v: i32| v + r.next_int_bound(21).unwrap_or(0) - 10;
        let at = [
            f64::from(offset(key.0)),
            f64::from(offset(key.1)),
            f64::from(offset(key.2)),
        ];
        self.audio.play(sound, Some(at), 5.0, 1.0);
    }
    /// `SpawnUtil.trySpawnMob(WARDEN, TRIGGERED, level, pos, 20, 5, 6,
    /// ON_TOP_OF_COLLIDER, false)`: every candidate spot creates a warden
    /// (`EntityType.create` draws its yaw from the level random and
    /// `finalizeSpawn` plays its agitated sound), which is discarded when
    /// `checkSpawnObstruction` fails.
    fn try_summon_warden(&mut self, key: (i32, i32, i32), warning: i32) -> bool {
        if warning < 4 {
            return false;
        }
        let Some(kind) = self.res.mob_types().get("minecraft:warden").cloned() else {
            return false;
        };
        for _ in 0..20 {
            let r = &mut self.world.random;
            let dx = r.next_int_bound(11).unwrap_or(0) - 5;
            let dz = r.next_int_bound(11).unwrap_or(0) - 5;
            // `SpawnUtil.trySpawnMob` refuses a candidate outside the
            // world border (the block position itself, margin 0) before
            // it looks for ground or creates the mob, then retries.
            if !self.border.geometry().is_within_bounds(
                f64::from(key.0 + dx),
                f64::from(key.2 + dz),
                0.0,
            ) {
                continue;
            }
            let Some(at) = self.spawn_position(key.0 + dx, key.1 + 6, key.2 + dz, 6) else {
                continue;
            };
            let spot = [
                f64::from(at.0) + 0.5,
                f64::from(at.1),
                f64::from(at.2) + 0.5,
            ];
            let yaw = mod_api::client::camera::wrap_degrees(self.world.random.next_float() * 360.0);
            self.next_entity += 1;
            let mut mob = Mob::new(
                self.next_entity,
                kind.clone(),
                horizon_core::geometry::Vec3::new(spot[0], spot[1], spot[2]),
                yaw,
            );
            // Warden.finalizeSpawn, then Mob.finalizeSpawn's draws from the
            // level random: the follow range bonus and left-handedness.
            let mut events = Vec::new();
            warden::finalize(&mut mob, true, &mut events);
            let _ = self.handle_mob_events(events);
            let r = &mut self.world.random;
            let bonus = r.triangle(0.0, 0.11485000000000001);
            mob.attrs.follow_range += mob.kind.follow_range * bonus;
            mob.update_max_visited_nodes();
            let _left_handed = r.next_float() < 0.05;
            if !self.warden_fits(&mob) {
                continue;
            }
            self.mobs.push(mob);
            self.native_mobs_joined(self.mobs.len() - 1, false);
            return true;
        }
        false
    }
    /// `SpawnUtil.moveToPossibleSpawnPosition` with `ON_TOP_OF_COLLIDER`.
    fn spawn_position(&self, x: i32, y: i32, z: i32, range: i32) -> Option<(i32, i32, i32)> {
        use horizon_client::mobs::data;
        let flags = |b: BlockStateId| self.res.mob_data().state(b);
        let mut search = y;
        let mut above = self.world.block(x, search, z);
        for _ in (-range..=range).rev() {
            search -= 1;
            let current = self.world.block(x, search, z);
            let empty_above = flags(above).top == 0.0;
            let full_top = flags(current).flags & data::STURDY_TOP != 0;
            if empty_above && full_top {
                return Some((x, search + 1, z));
            }
            above = current;
        }
        None
    }
    /// `Warden.checkSpawnObstruction`: no liquid in its box, no living entity
    /// in the way (`isUnobstructed`), and no block collision.
    fn warden_fits(&self, mob: &Mob) -> bool {
        let bounds = mob.bounds();
        let player_blocks = self
            .level_players()
            .iter()
            .any(|p| p.alive && !p.spectator && p.bounds.intersects(bounds));
        if player_blocks
            || self
                .mobs
                .iter()
                .any(|m| !m.removed && m.alive() && m.bounds().intersects(bounds))
        {
            return false;
        }
        let others: Vec<horizon_client::mobs::Seen> = Vec::new();
        let w = self.mob_world_base(&others);
        let min = bounds.min_position();
        let max = bounds.max_position();
        // Level.containsAnyLiquid: floor(min) up to ceil(max), exclusive.
        for x in min.x.floor() as i32..max.x.ceil() as i32 {
            for y in min.y.floor() as i32..max.y.ceil() as i32 {
                for z in min.z.floor() as i32..max.z.ceil() as i32 {
                    if w.fluid(x, y, z) != horizon_client::blocks::Fluid::None {
                        return false;
                    }
                }
            }
        }
        w.no_collision(bounds)
    }

    // ---- darkness ----

    /// The darkness effect's blend, where this game ticks the player in its
    /// own level (a server's client ticks it in `tick_client_effects`).
    fn tick_darkness_blend(&mut self) {
        self.sculk.darkness = darkness_blend_tick(&self.potions.effects, self.sculk.darkness);
    }
    /// `LivingEntity.getEffectBlendFactor` for darkness: its blend at the partial tick, and
    /// nothing once the effect is gone, though the blend is only dropped at the next tick.
    pub(super) fn darkness_blend(&self, partial: f32) -> f32 {
        if self.potions.effects.get("darkness").is_none() {
            return 0.0;
        }
        let (previous, current) = self.sculk.darkness;
        previous + (current - previous) * partial
    }
    /// The fog's view of the darkness effect, while it is on.
    pub(super) fn darkness_fog(&self) -> Option<f32> {
        self.potions
            .effects
            .get("darkness")
            .map(|_| self.darkness_blend(self.clock.fraction() as f32))
    }
    /// `LightmapRenderStateExtractor`: (brightness taken off the gamma
    /// option, the pulsing light scale).
    pub(super) fn darkness_lighting(&self, partial: f32) -> (f32, f32) {
        let scale = self.darkness_scale(partial);
        let modifier = self.darkness_blend(partial) * scale;
        let pulse = ((self.visual_ticks() as f32 - partial) * std::f32::consts::PI * 0.025).cos()
            * 0.45
            * modifier;
        (modifier, pulse.max(0.0) * scale)
    }

    /// The Darkness Pulsing option, then `darkness_scale` listeners' answer while darkness is
    /// drawn.
    fn darkness_scale(&self, partial: f32) -> f32 {
        let option = self.settings.file.double("darknessEffectScale") as f32;
        if !mod_api::__private::listened(mod_api::HookId::DarknessScale)
            || self.darkness_blend(partial) <= 0.0
        {
            return option;
        }
        let mut scale = option;
        self.native_darkness_scale(partial, &mut scale);
        // NaN is in no range, so it is refused too.
        if (0.0..=1.0).contains(&scale) {
            scale
        } else {
            option
        }
    }

    /// `GameRenderer.nightVisionScale` for a night vision effect of `duration`
    /// ticks, then `night_vision_scale` listeners' answer.
    pub(in crate::game) fn night_vision_scale(&self, duration: i32, partial: f32) -> f32 {
        // MobEffectInstance.endsWithin(200); -1 is infinite.
        let vanilla = if !(0..=200).contains(&duration) {
            1.0
        } else {
            0.7 + ((duration as f32 - partial) * std::f32::consts::PI * 0.2).sin() * 0.3
        };
        if !mod_api::__private::listened(mod_api::HookId::NightVisionScale) {
            return vanilla;
        }
        let mut scale = vanilla;
        self.native_night_vision_scale(partial, &mut scale);
        // NaN is in no range, so it is refused too.
        if (0.0..=1.0).contains(&scale) {
            scale
        } else {
            vanilla
        }
    }

    /// `LightmapRenderStateExtractor`: the night vision effect's intensity
    /// (`GameRenderer.nightVisionScale`), or conduit power's water vision.
    pub(in crate::game) fn night_vision_intensity(&self, partial: f32) -> f32 {
        use mod_api::client::fog::FogType;
        if let Some(e) = self.potions.effects.get("night_vision") {
            return self.night_vision_scale(e.duration, partial);
        }
        if self.potions.effects.get("conduit_power").is_some()
            && let Some(eye) = self.eye_position()
        {
            let in_water = self.camera_fog_type(eye) == FogType::Water;
            return self.fog.water_vision(in_water);
        }
        0.0
    }

    /// `Warden.applyDarknessAround` / `MobEffectUtil.addEffectToPlayersAround`:
    /// a player allied to `source` (the warden; none for a shrieker) is spared.
    pub(super) fn apply_darkness(&mut self, at: [f64; 3], radius: f64, source: Option<u32>) {
        self.for_each_player(|g| {
            let allied = source.is_some_and(|id| {
                horizon_client::scoreboard::teams_allied(g.mob_team(id), g.player_team())
            });
            if !allied {
                g.darkness_on_player(at, radius);
            }
        });
    }
    fn darkness_on_player(&mut self, at: [f64; 3], radius: f64) {
        if self.creative || self.spectator() {
            return;
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let d = [
            p.position.x - at[0],
            p.position.y - at[1],
            p.position.z - at[2],
        ];
        if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] >= radius * radius {
            return;
        }
        if let Some(active) = self.potions.effects.get("darkness")
            && active.duration > warden::DARKNESS_REAPPLY - 1
        {
            return;
        }
        // `new MobEffectInstance(DARKNESS, 260, 0, false, false)`: no
        // particles and no icon (#11385).
        let effect =
            horizon_client::effects::EffectInstance::new("darkness", warden::DARKNESS_DURATION, 0)
                .with_flags(false, false);
        self.potions.effects.add(effect);
    }

    // ---- catalysts ----

    /// `SculkCatalystBlockEntity.CatalystListener.handleGameEvent` for the
    /// death of a mob: the nearest catalyst within 8 blocks takes its
    /// experience. Returns whether it was consumed.
    pub(super) fn catalyst_takes_experience(
        &mut self,
        at: [f64; 3],
        experience: impl FnOnce(&mut Self) -> u32,
    ) -> bool {
        // GameEventDispatcher: catalysts are BY_DISTANCE listeners, handled
        // nearest first (exact distance to the block centre); a tie keeps the
        // order they were visited in: chunk x, chunk z, section y, then the
        // order they registered in. The first one takes the experience.
        let source = block_of(at);
        let alias = self.world.chunks.alias().clone();
        let mut candidates: Vec<(f64, (i32, i32, i32), usize, (i32, i32, i32))> = Vec::new();
        for (order, key) in self.sculk.index.iter().copied().enumerate() {
            // The catalyst at its alias nearest the death: the index keeps stored positions.
            let (nx, nz) = alias.nearest_block(key.0, key.2, &[[at[0], at[2]]]);
            let near = (nx, key.1, nz);
            if dist_sqr(source, near) > 64 {
                continue;
            }
            let is_catalyst = matches!(
                self.world.block_entities.get(&key),
                Some(BlockEntity::Sculk(e)) if e.kind == SculkKind::Catalyst
            );
            if is_catalyst {
                let c = center(near);
                let d = (at[0] - c[0]).powi(2) + (at[1] - c[1]).powi(2) + (at[2] - c[2]).powi(2);
                candidates.push((d, (near.0 >> 4, near.2 >> 4, near.1 >> 4), order, key));
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let nearest = candidates.first().map(|c| (c.3, ()));
        let Some((key, _)) = nearest else {
            return false;
        };
        let xp = experience(self);
        if xp > 0 {
            // sourcePosition.relative(UP, 0.5)
            let start = BlockPos::new(source[0], (at[1] + 0.5).floor() as i32, source[2]);
            if let Some(e) = self.sculk_entity(key) {
                e.spreader.add_cursors(start, xp as i32);
            }
        }
        self.catalyst_bloom(key);
        true
    }
    fn catalyst_bloom(&mut self, key: (i32, i32, i32)) {
        let pos = BlockPos::new(key.0, key.1, key.2);
        let mut bloom_ticks = None;
        self.native_sculk_pulse_length("catalyst_bloom", PULSE_TICKS, &mut bloom_ticks);
        self.with_level(|b, level, ticks| b.sculk_catalyst_bloom(level, ticks, pos, bloom_ticks));
        self.native_sculk_bloom(self.dim.id(), [key.0, key.1, key.2]);
        let _ = self.process_level_events();
        let c = center(key);
        let options = ParticleOptions::simple(ParticleType::SculkSoul);
        for _ in 0..2 {
            // Client-side (LevelEventHandler / particles): the client random.
            let r = self.particles.random();
            let p = [
                c[0] + r.next_gaussian() * 0.2,
                c[1] + 0.65,
                c[2] + r.next_gaussian() * 0.2,
            ];
            self.particles.add(&options, p, [0.0; 3]);
        }
        let pitch = 0.6 + self.world.random.next_float() * 0.4;
        self.audio
            .play("minecraft:block.sculk_catalyst.bloom", Some(c), 2.0, pitch);
    }

    // ---- particles ----

    /// `LevelEvent` 3006: charge cursors moving over sculk, or popping.
    pub(super) fn sculk_charge_event(&mut self, pos: BlockPos, data: i32) {
        let c = center((pos.x, pos.y, pos.z));
        let count = data >> 6;
        if count > 0 {
            // Client-side (LevelEventHandler / particles): the client random.
            let r = self.particles.random();
            if r.next_float() < 0.3 + count as f32 * 0.1 {
                let volume = 0.15 + 0.02 * (count * count) as f32 * r.next_float();
                let pitch = 0.4 + 0.3 * count as f32 * r.next_float();
                self.audio
                    .play("minecraft:block.sculk.charge", Some(c), volume, pitch);
            }
            let face_data = data & 63;
            let faces: Vec<(Direction, f32, f64)> = if face_data == 0 {
                Direction::ALL
                    .into_iter()
                    .map(|d| {
                        let roll = if d == Direction::Down {
                            std::f32::consts::PI
                        } else {
                            0.0
                        };
                        let factor = if matches!(d, Direction::Up | Direction::Down) {
                            0.65
                        } else {
                            0.57
                        };
                        (d, roll, factor)
                    })
                    .collect()
            } else {
                horizon_world::level::sculk::unpack_faces(face_data)
                    .into_iter()
                    .map(|d| {
                        let roll = if d == Direction::Up {
                            std::f32::consts::PI
                        } else {
                            0.0
                        };
                        (d, roll, 0.35)
                    })
                    .collect()
            };
            for (direction, roll, factor) in faces {
                let repetitions = self
                    .particles
                    .random()
                    .next_int_bound(count + 1)
                    .unwrap_or(0);
                for _ in 0..repetitions {
                    self.spawn_particle_on_face(pos, direction, roll, factor);
                }
            }
        } else {
            self.audio
                .play("minecraft:block.sculk.charge", Some(c), 1.0, 1.0);
            let solid = self
                .res
                .facts()
                .get(self.world.block(pos.x, pos.y, pos.z))
                .full_collision;
            let (particles, spread) = if solid { (40, 0.45f32) } else { (20, 0.25f32) };
            let options = ParticleOptions::simple(ParticleType::SculkChargePop);
            for _ in 0..particles {
                // Client-side (LevelEventHandler / particles): the client random.
                let r = self.particles.random();
                let v = [
                    2.0 * r.next_float() - 1.0,
                    2.0 * r.next_float() - 1.0,
                    2.0 * r.next_float() - 1.0,
                ];
                let at = [
                    c[0] + f64::from(v[0] * spread),
                    c[1] + f64::from(v[1] * spread),
                    c[2] + f64::from(v[2] * spread),
                ];
                let speed = [
                    f64::from(v[0] * 0.07),
                    f64::from(v[1] * 0.07),
                    f64::from(v[2] * 0.07),
                ];
                self.particles.add(&options, at, speed);
            }
        }
    }
    /// `ParticleUtils.spawnParticleOnFace` for a sculk charge.
    fn spawn_particle_on_face(&mut self, pos: BlockPos, face: Direction, roll: f32, factor: f64) {
        let c = center((pos.x, pos.y, pos.z));
        let step = face.normal();
        // Client-side (LevelEventHandler / particles): the client random.
        let r = self.particles.random();
        let mut jitter = || r.next_double() - 0.5;
        let mut at = [0.0; 3];
        for i in 0..3 {
            at[i] = c[i]
                + if step[i] == 0 {
                    jitter()
                } else {
                    f64::from(step[i]) * factor
                };
        }
        let mut speed = [0.0; 3];
        for i in 0..3 {
            let s = (r.next_double() * 2.0 - 1.0) * f64::from(0.005f32);
            speed[i] = if step[i] == 0 { s } else { 0.0 };
        }
        self.particles
            .add(&ParticleOptions::sculk_charge(roll), at, speed);
    }
    /// `LevelEventHandler.levelEvent` 3007: ten shrieks and a local sound.
    pub(super) fn shriek_event(&mut self, pos: BlockPos) {
        let top = f64::from(pos.y) + 0.5;
        for i in 0..10 {
            self.particles.add(
                &ParticleOptions::shriek(i * 5),
                [f64::from(pos.x) + 0.5, top, f64::from(pos.z) + 0.5],
                [0.0; 3],
            );
        }
        let state = self.world.block(pos.x, pos.y, pos.z);
        if self.state_property(state, "waterlogged") != Some("true") {
            let pitch = 0.6 + self.particles.random().next_float() * 0.4;
            self.audio.play_unshared(
                "minecraft:block.sculk_shrieker.shriek",
                Some([f64::from(pos.x) + 0.5, top, f64::from(pos.z) + 0.5]),
                2.0,
                pitch,
            );
        }
    }

    /// `ServerLevel.sendParticles(new VibrationParticleOption(...), origin,
    /// 1, 0, 0, 0, 0)` from `VibrationSystem.Ticker.trySelectAndScheduleVibration`:
    /// the window draws it when it is a client, and every player within 32
    /// blocks is sent it.
    fn vibration_particle(
        &mut self,
        source: PositionSource,
        from: [f64; 3],
        to: [f64; 3],
        ticks: i32,
    ) {
        let options = ParticleOptions::vibration(source, to, ticks);
        if self.options.execution_role.is_client() {
            self.particles.vibration(from, to, ticks);
        }
        self.lan_send_particles(super::lan_particles::QueuedParticle {
            dimension: self.dim.id(),
            options: options.into(),
            state: None,
            at: from,
            spread: [0.0; 3],
            speed: [0.0; 3],
            count: 1,
            randomization: 0,
            force: false,
        });
    }
    /// A vibration travelling to a warden or allay (`MobEvent::Vibration`).
    pub(super) fn mob_vibration_particle(
        &mut self,
        source: horizon_protocol::entity_data::PositionSource,
        from: [f64; 3],
        to: [f64; 3],
        ticks: i32,
    ) {
        let source = super::lan_particles::particle_position_source(&source);
        self.vibration_particle(source, from, to, ticks);
    }
    /// `Warden.clientDiggingParticles`: thirty crumbs of the block underfoot.
    pub(super) fn warden_dig_particles(&mut self, at: [f64; 3]) {
        let below = (
            at[0].floor() as i32,
            (at[1] - 0.2).floor() as i32,
            at[2].floor() as i32,
        );
        let state = self.world.block(below.0, below.1, below.2);
        let Some((sprite, tint)) = self.particle_sprite(state, [below.0, below.1, below.2]) else {
            return;
        };
        for _ in 0..30 {
            // Client-side (LevelEventHandler / particles): the client random.
            let r = self.particles.random();
            let off = |v: f32| f64::from(v * 1.4 - 0.7);
            let p = [
                at[0] + off(r.next_float()),
                at[1],
                at[2] + off(r.next_float()),
            ];
            let particle =
                horizon_client::particles::Particle::terrain(r, p, [0.0; 3], sprite.clone(), tint);
            self.particles.push(particle);
        }
    }

    // ---- entity events ----

    /// `Projectile.shoot` / `onHit`: a projectile of `owner` at a position.
    pub(super) fn projectile_event(
        &mut self,
        event: &'static str,
        owner: Option<Who>,
        at: [f64; 3],
    ) {
        let mut ctx = Context::default();
        if event == "minecraft:projectile_shoot" {
            // The shooter is the source of the shot.
            ctx = self.who_context(owner, None);
        } else {
            ctx.owner = owner;
            ctx.player = owner == Some(Who::Player);
        }
        self.post_game_event(event, at, ctx);
    }
    /// Retain the projectile as the landing event source and the
    /// shooter as its owner, even when the projectile is held out for ticking.
    pub(in crate::game) fn projectile_landed_event(
        &mut self,
        id: u32,
        owner: Option<Who>,
        at: [f64; 3],
    ) {
        let player = owner == Some(Who::Player) || self.rides_player(owner);
        // Taken, so an event posted while this one is heard doesn't name them.
        let thrower = self.sculk.thrower.take();
        let ctx = sculk::projectile_land_context(id, owner, thrower, player);
        self.post_game_event("minecraft:projectile_land", at, ctx);
    }
    /// An event of the projectile `id` itself (`Context.of(this)`): the
    /// projectile is its source and the shooter its owner, also once the
    /// projectile has been discarded (`ShulkerBullet.destroy`).
    pub(in crate::game) fn projectile_source_event(
        &mut self,
        event: &'static str,
        id: u32,
        owner: Option<Who>,
        at: [f64; 3],
    ) {
        let ctx = Context {
            source: (id != 0).then_some(EventSource::Entity(id)),
            owner,
            player: owner == Some(Who::Player),
            ..Context::default()
        };
        self.post_game_event(event, at, ctx);
    }
    /// `ServerExplosion.explode`'s `level.gameEvent(source, EXPLODE, center)`:
    /// the entity the blast was set off by is the source, and a projectile's
    /// owner comes with it (`VibrationInfo.getProjectileOwner`), so a shrieker
    /// answers a player's wind charge or sent-back fireball and a warden gets
    /// angry at the shooter. A blast of a guest's posts as theirs, outside
    /// their turn too; once they have left it names no player.
    pub(in crate::game) fn explode_event(&mut self, at: [f64; 3], mut blast: BlastEventSource) {
        if let Some(conn) = blast.guest.take()
            && self.lan_acting != Some(conn)
            && (blast.source == Some(EventSource::Player) || blast.owner == Some(Who::Player))
        {
            if self
                .as_guest(conn, |g| g.explode_event(at, blast))
                .is_some()
            {
                return;
            }
            blast.source = blast.source.filter(|s| *s != EventSource::Player);
            blast.owner = blast.owner.filter(|o| *o != Who::Player);
        }
        let ctx = self.event_source_context(blast.source, None);
        let mut ctx = self.with_projectile_owner(ctx, blast.owner);
        // A creeper out of the list is still a living source a warden may
        // target (`Warden.canTargetEntity` while it explodes), with the
        // source bounds it carried winning the border half of that check
        // (`warden_listen` cannot look the mob up any more).
        if blast.exploding
            && let Some(EventSource::Mob(id)) = blast.source
            && self.mob_slot(id).is_none()
        {
            ctx.targetable = blast
                .source_bounds
                .is_none_or(|b| warden_brain::box_within_border(Some(self.border.geometry()), b));
        }
        self.post_game_event("minecraft:explode", at, ctx);
    }
    /// The explode source of the projectile `id`: its owner while that is
    /// still there (`Projectile.getOwner`), `guest` the player who shot it.
    pub(in crate::game) fn projectile_blast_event(
        &self,
        id: u32,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> BlastEventSource {
        let owner = owner.filter(|o| match *o {
            Who::Mob(m) => self.mobs.iter().any(|mob| mob.id == m && !mob.removed),
            Who::Player => true,
        });
        BlastEventSource::projectile(id, owner, guest)
    }
    /// [`Self::projectile_landed_event`] for a projectile the served player
    /// `guest` threw, named by their UUID (`VibrationInfo.projectileOwnerUuid`):
    /// a trident lands outside their turn, and a projectile that hits another
    /// player lands in that player's turn, where `Who::Player` is someone
    /// else. A shrieker a sensor's click sets off from it then warns by the
    /// thrower's own tracker.
    pub(in crate::game) fn projectile_landed_by(
        &mut self,
        id: u32,
        owner: Option<Who>,
        guest: Option<u32>,
        at: [f64; 3],
    ) {
        let thrower = guest
            .and_then(|conn| self.lan.as_ref()?.hub.guest(conn))
            .map(|g| horizon_client::lan::playerdata::uuid_ints(g.uuid));
        let outer = std::mem::replace(&mut self.sculk.thrower, thrower);
        self.projectile_landed_event(id, owner, at);
        self.sculk.thrower = outer;
    }
    /// [`Self::projectile_landed_by`] on the block at `pos`: posted at its
    /// centre with the state left there, which no sensor hears on wool
    /// (`Context.of(this, state)`).
    pub(in crate::game) fn projectile_landed_on(
        &mut self,
        id: u32,
        owner: Option<Who>,
        guest: Option<u32>,
        pos: [i32; 3],
    ) {
        let thrower = guest
            .and_then(|conn| self.lan.as_ref()?.hub.guest(conn))
            .map(|g| horizon_client::lan::playerdata::uuid_ints(g.uuid));
        let state = Some(self.world.block(pos[0], pos[1], pos[2]));
        let player = owner == Some(Who::Player) || self.rides_player(owner);
        let ctx = Context {
            affected_state: state,
            dampening_state: self.state_dampens(state),
            ..sculk::projectile_land_context(id, owner, thrower, player)
        };
        let at = pos.map(|v| f64::from(v) + 0.5);
        self.post_game_event("minecraft:projectile_land", at, ctx);
    }
    /// A projectile's own event (`gameEvent(event)`, `Context.of(this, state)`):
    /// its owner as the projectile's owner, `state` the affected state. A
    /// guest's projectile posts as theirs, or with no owner once they have left
    /// (`Projectile.getOwner`), as its shot does.
    pub(super) fn projectile_own_event(
        &mut self,
        event: &'static str,
        owner: Option<Who>,
        guest: Option<u32>,
        at: [f64; 3],
        state: Option<BlockStateId>,
    ) {
        if let Some(conn) = guest.filter(|conn| owner.is_some() && self.lan_acting != Some(*conn)) {
            let posted = self
                .as_guest(conn, |g| {
                    g.projectile_own_event(event, owner, None, at, state);
                })
                .is_some();
            if !posted {
                self.projectile_own_event(event, None, None, at, state);
            }
            return;
        }
        let mut ctx = Context {
            dampening_state: self.state_dampens(state),
            ..Context::default()
        };
        ctx.owner = owner;
        ctx.player = owner == Some(Who::Player);
        self.post_game_event(event, at, ctx);
    }
    /// `Entity.checkFallDamage` for a landing reported by its footprint
    /// (armor stands). Movers that recorded a support use it directly.
    pub(super) fn landing_pos(&self, position: Vec3, bounds: Aabb) -> BlockPos {
        self.supporting_block(position, bounds)
            .unwrap_or_else(|| self.legacy_on_pos(position, None))
    }
    /// `Entity.checkFallDamage` uses the actual support for HIT_GROUND,
    /// which can be different from the legacy cell used by `Block.fallOn`.
    pub(super) fn landing_state(&self, position: Vec3, support: Option<BlockPos>) -> BlockStateId {
        let p = support.unwrap_or_else(|| self.legacy_on_pos(position, None));
        self.world.block(p.x, p.y, p.z)
    }
    /// `Entity.getOnPosLegacy`: keep the supporting column, including the
    /// special heights of fences, walls and gates.
    pub(super) fn legacy_on_pos(&self, position: Vec3, support: Option<BlockPos>) -> BlockPos {
        crate::motion::legacy_block_support_at(
            &self.world,
            self.world_movement(),
            position,
            support,
        )
    }
    /// The player shot or threw something.
    pub(super) fn player_projectile_shot(&mut self) {
        if let Some(p) = self.player.as_ref() {
            let at = [
                p.position.x,
                p.position.y + f64::from(self.eye),
                p.position.z,
            ];
            self.projectile_event("minecraft:projectile_shoot", Some(Who::Player), at);
        }
    }

    /// Events from entities moving, getting hurt and dying, derived from what
    /// changed this tick.
    fn tick_entity_events(&mut self) {
        self.tick_player_sculk_events();
        self.tick_mob_sculk_events();
        self.tick_vehicle_sculk_events();
        self.item_redstone_steps();
    }
    /// `ItemEntity.tick` steps on redstone ore even on a tick with no move.
    fn item_redstone_steps(&mut self) {
        let ticking = self.entity_ticking_area();
        for i in 0..self.dropped.len() {
            let item = &self.dropped[i];
            let p = item.position;
            if item.on_ground && ticking(p.x.floor() as i32, p.z.floor() as i32) {
                let on = self.legacy_on_pos(p, item.support.supporting_block);
                self.redstone_ore_at([on.x, on.y, on.z], false);
            }
        }
    }

    /// `Entity.checkFallDamage` emits HIT_GROUND after the block's fallOn.
    pub(in crate::game) fn post_landing_event(
        &mut self,
        position: Vec3,
        support: Option<BlockPos>,
        living: bool,
    ) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        self.sculk_prepare();
        let state = self.landing_state(position, support);
        let mut context = self.who_context(None, Some(state));
        context.living = living;
        self.post_game_event(
            "minecraft:hit_ground",
            [position.x, position.y, position.z],
            context,
        );
    }

    /// `GameEvent.Context.of(entity, state)` includes the landing entity,
    /// even if the falling block places itself and disappears this tick.
    pub(super) fn post_non_living_landing(
        &mut self,
        id: u32,
        position: Vec3,
        support: Option<BlockPos>,
        item: Option<&horizon_client::entities::ItemEntity>,
    ) {
        let state = self.landing_state(position, support);
        self.post_non_living_move_event(
            id,
            item,
            "minecraft:hit_ground",
            [position.x, position.y, position.z],
            Some(state),
        );
    }

    /// `ItemEntity.dampensVibrations` reads the moving stack. The item
    /// list is lifted out of the game during the turn, so use that item
    /// directly for both HIT_GROUND and SPLASH.
    pub(super) fn post_non_living_move_event(
        &mut self,
        id: u32,
        item: Option<&horizon_client::entities::ItemEntity>,
        event: &'static str,
        at: [f64; 3],
        state: Option<BlockStateId>,
    ) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        self.sculk_prepare();
        self.post_game_event_with(event, at, |g| {
            let mut ctx = g.non_living_event_context(id, state, item);
            ctx.source_uuid = Some(g.uuid_for(id));
            ctx
        });
    }

    /// Entity.move emits on the authoritative server too, for each ServerPlayer.
    pub(super) fn tick_player_sculk_events(&mut self) {
        // The player.
        let player = self.player.as_ref().map(|p| {
            (
                [p.position.x, p.position.y, p.position.z],
                p.ground.on_ground,
                p.health.health(),
                p.flying,
            )
        });
        if let Some((at, on_ground, health, flying)) = player {
            let crouch = self.keys.held(Action::Sneak);
            if on_ground && !self.spectator() && !self.current_staff_vanished() {
                self.step_on_redstone_ore(at, crouch, true);
            }
            self.mount_events(Who::Player, self.riding, true);
            let in_water = self.in_water_at(at);
            self.entity_motion_events(
                Who::Player,
                at,
                on_ground,
                in_water,
                crouch && on_ground,
                flying,
                false,
            );
            if let Some(last) = self.sculk.last_health
                && health < last
                && !self.current_staff_vanished()
            {
                self.post_entity_event("minecraft:entity_damage", Who::Player);
            }
            self.sculk.last_health = Some(health);
        }
    }

    /// `RedStoneOreBlock.spawnParticles`: a red dust puff for each face of the
    /// ore that is not against a solid block. Non-axis coordinates draw from
    /// the level random, x then y then z: the server's `world.random` on the
    /// server (`interact`/`attack`, whose `addParticle` draws still count),
    /// the client level random in remote prediction. It is
    /// `level.addParticle`, so only the local player's own click or step
    /// draws it, not a guest's turn.
    pub(super) fn redstone_ore_particles(&mut self, pos: [i32; 3]) {
        if self.lan_acting.is_some()
            || !matches!(
                &*self.block_name(pos),
                "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore"
            )
        {
            return;
        }
        // Direction.values(): down, up, north, south, west, east.
        const FACES: [[i32; 3]; 6] = [
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [-1, 0, 0],
            [1, 0, 0],
        ];
        for step in FACES {
            let next = [pos[0] + step[0], pos[1] + step[1], pos[2] + step[2]];
            let state = self.world.block(next[0], next[1], next[2]);
            if self.res.facts().get(state).solid_render {
                continue;
            }
            let mut at = [0.0f64; 3];
            for axis in 0..3 {
                at[axis] = if step[axis] != 0 {
                    0.5 + 0.5625 * f64::from(step[axis])
                } else if self.remote.is_none() && !self.options.execution_role.is_client() {
                    f64::from(self.world.random.next_float())
                } else {
                    f64::from(self.particles.level_random().next_float())
                };
            }
            self.particles.add(
                &horizon_client::particles::ParticleOptions::dust([1.0, 0.0, 0.0], 1.0),
                [
                    f64::from(pos[0]) + at[0],
                    f64::from(pos[1]) + at[1],
                    f64::from(pos[2]) + at[2],
                ],
                [0.0; 3],
            );
        }
    }

    /// `RedStoneOreBlock.stepOn`: standing on the ore lights it, unless the
    /// entity is stepping carefully (`attack_block` only lights an unlit ore).
    fn step_on_redstone_ore(&mut self, at: [f64; 3], carefully: bool, burst: bool) {
        if carefully {
            return;
        }
        // getOnPosLegacy: 0.2 below the feet.
        let pos = [
            at[0].floor() as i32,
            (at[1] - 0.2).floor() as i32,
            at[2].floor() as i32,
        ];
        self.redstone_ore_at(pos, burst);
    }
    fn redstone_ore_at(&mut self, pos: [i32; 3], burst: bool) {
        self.sculk_prepare();
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if self.state_is(&self.sculk.tables.redstone_ore, state) {
            // The dust is the local player's client effect, not a mob's or an item's.
            if burst {
                self.redstone_ore_particles(pos);
            }
            let _ = self.attack_block(pos);
        }
    }

    /// `BlockPlaceContext.canPlace` for a click on the ore at `pos` through
    /// `face`, in the real placement context of the click (clicked face and
    /// point, inside flag, the player's yaw, pitch and sneaking, the held
    /// item): the clicked cell or the cell past the face can be replaced.
    pub(super) fn redstone_ore_can_place(
        &mut self,
        pos: [i32; 3],
        face: [i32; 3],
        point: [f64; 3],
        inside: bool,
        sneaking: bool,
        held: Option<&horizon_client::items::ItemStack>,
    ) -> bool {
        let Some(held) = held.filter(|s| {
            self.res
                .items()
                .get(&s.item)
                .is_some_and(|i| i.block.is_some())
        }) else {
            return false;
        };
        let face = Direction::ALL
            .into_iter()
            .find(|d| d.normal() == face)
            .unwrap_or(Direction::Up);
        let ctx = horizon_world::level::PlaceContext {
            clicked_pos: BlockPos::new(pos[0], pos[1], pos[2]),
            face,
            hit: Vec3::new(point[0], point[1], point[2]),
            inside,
            source: horizon_world::level::PlacementSource::Player {
                yaw: self.yaw,
                pitch: self.pitch,
                sneaking,
            },
            item: held.item.to_string(),
            can_use_game_master_blocks: self.can_use_game_master_blocks(),
        };
        self.with_placed_stack(held, |b, level, ticks| {
            b.block_place_can_place(level, ticks, &ctx)
        })
    }

    /// `RedStoneOreBlock.useItemOn`: the ore's interact runs whatever the
    /// hand holds — dust on the client, lit on the server. PASS (placement
    /// continues) only when the hand holds a block item that can be placed
    /// (`BlockPlaceContext.canPlace`); SUCCESS otherwise.
    pub(super) fn use_redstone_ore(
        &mut self,
        pos: [i32; 3],
        face: [i32; 3],
        point: [f64; 3],
        inside: bool,
        sneaking: bool,
        held: Option<&horizon_client::items::ItemStack>,
    ) -> Result<Option<mod_api::InteractionResult>> {
        use mod_api::InteractionResult as Answer;
        if !matches!(
            &*self.block_name(pos),
            "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore"
        ) {
            return Ok(None);
        }
        self.redstone_ore_particles(pos);
        self.attack_block(pos)?;
        Ok(Some(
            if self.redstone_ore_can_place(pos, face, point, inside, sneaking, held) {
                Answer::Pass
            } else {
                Answer::Success
            },
        ))
    }

    pub(in crate::game) fn tick_mob_sculk_events(&mut self) {
        let mut snapshot = std::mem::take(&mut self.sculk.mob_snapshot_scratch);
        snapshot.clear();
        snapshot.extend(self.mobs.iter().filter(|m| m.alive()).map(|m| {
            (
                m.id,
                [m.position.x, m.position.y, m.position.z],
                m.on_ground,
                m.fluids.in_water,
                m.species(),
                m.combat.damage_count(),
                m.extra.mount,
                m.age,
                m.species() == Species::Bat && horizon_client::mobs::bat::resting(m),
            )
        }));
        let mut slots = self
            .sculk
            .mob_slots_scratch
            .take()
            .unwrap_or_else(|| MobSlots {
                by_id: FxHashMap::default(),
                listeners: Vec::new(),
                next_entity: 0,
            });
        slots.by_id.clear();
        slots.by_id.reserve(self.mobs.len());
        for (i, m) in self.mobs.iter().enumerate() {
            slots.by_id.entry(m.id).or_insert(i);
        }
        slots.listeners.clear();
        slots.listeners.extend(
            self.mobs
                .iter()
                .enumerate()
                .filter(|(_, m)| matches!(m.species(), Species::Warden | Species::Allay))
                .map(|(i, m)| (i, m.id)),
        );
        slots.next_entity = self.next_entity;
        self.sculk.mob_slots = Some(slots);
        self.sculk.teleported.clear();
        // Steps, landings, splashes, flaps and stepping on redstone ore come
        // from the mob's own tick (Entity.move, LivingEntity.aiStep's
        // applyEffectsFromBlocks), which ServerLevel.tick runs only in
        // entity-ticking chunks: for the mobs `tick_creature_entities` ticked,
        // and those standing in that area (the sculk fixture posts before the
        // mobs tick). Damage and mounting are raised by `hurt` and
        // `startRiding`, ticking or not.
        let ticking = self.entity_ticking_area();
        for &(
            id,
            mut at,
            mut on_ground,
            mut in_water,
            species,
            mut damaged,
            mut vehicle,
            age,
            resting,
        ) in &snapshot
        {
            // A mob a hook moved after the snapshot ticks from where it is
            // now: `last` was reset there, so no step is walked. Its mount
            // (a `/tp` dismounts) and damage count are likewise the live ones.
            if self.sculk.teleported.contains(&id)
                && let Some(m) = self.mobs.iter().find(|m| m.id == id)
            {
                at = [m.position.x, m.position.y, m.position.z];
                (on_ground, in_water) = (m.on_ground, m.fluids.in_water);
                vehicle = m.extra.mount;
                damaged = m.combat.damage_count();
            }
            let ticked = self.creatures.ticked.contains(&id)
                || ticking(at[0].floor() as i32, at[2].floor() as i32);
            if on_ground && ticked {
                let carefully = matches!(species, Species::Cat | Species::Ocelot)
                    && self
                        .mob_slot(id)
                        .is_some_and(|i| self.mobs[i].stepping_carefully());
                self.step_on_redstone_ore(at, carefully, false);
            }
            // A mob first seen already riding raised its event when it spawned.
            let seen = self.sculk.steps.contains_key(&Who::Mob(id));
            self.mount_events(Who::Mob(id), vehicle, seen);
            let emits = !matches!(species, Species::Shulker);
            if emits && !ticked {
                // Where it is now, without a move: a mob put elsewhere while
                // it did not tick (a command) walked nowhere.
                let entry = self.sculk.steps.entry(Who::Mob(id)).or_insert(Steps {
                    move_dist: 0.0,
                    next_step: 1.0,
                    last: at,
                    on_ground,
                    in_water,
                });
                entry.last = at;
                entry.on_ground = on_ground;
                entry.in_water = in_water;
            } else if emits {
                let warden = species == Species::Warden;
                self.entity_motion_events(
                    Who::Mob(id),
                    at,
                    on_ground,
                    in_water,
                    false,
                    false,
                    warden,
                );
                // Entity.processFlappingMovement: what flaps this move flaps
                // over air only (the mob's own `MobEvent::GameEvent` is not
                // read here).
                if flaps(species, resting, on_ground, age) {
                    let below = self.world.block(
                        at[0].floor() as i32,
                        (at[1] - 1.0e-5).floor() as i32,
                        at[2].floor() as i32,
                    );
                    if self.res.facts().is_air(below) {
                        self.post_entity_event("minecraft:flap", Who::Mob(id));
                    }
                }
            }
            let seen = self.sculk.damaged.get(&id).copied().unwrap_or(0);
            // A fresh tracker under a reused id starts from zero: all of its
            // hits are new.
            let fresh = if damaged >= seen {
                damaged - seen
            } else {
                damaged
            };
            if fresh > 0 {
                self.sculk.damaged.insert(id, damaged);
                for _ in 0..fresh {
                    self.post_entity_event("minecraft:entity_damage", Who::Mob(id));
                }
            }
        }
        snapshot.clear();
        self.sculk.mob_snapshot_scratch = snapshot;
        self.sculk.mob_slots_scratch = self.sculk.mob_slots.take();
        let mut alive = std::mem::take(&mut self.sculk.alive_scratch);
        alive.clear();
        alive.extend(self.mobs.iter().map(|m| m.id));
        self.sculk.damaged.retain(|id, _| alive.contains(id));
        self.sculk.steps.retain(|who, _| match who {
            Who::Player => true,
            Who::Mob(id) => alive.contains(id),
        });
        self.sculk.mounts.retain(|who, _| match who {
            Who::Player => true,
            Who::Mob(id) => alive.contains(id),
        });
        alive.clear();
        self.sculk.alive_scratch = alive;
    }
    /// Where the vehicle `id` stands: a mob, boat, minecart or cushion.
    fn vehicle_position(&mut self, id: u32) -> Option<[f64; 3]> {
        let p = if let Some(i) = self.mob_slot(id) {
            self.mobs[i].position
        } else if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            b.position
        } else if let Some(c) = self.carts.iter().find(|c| c.id == id) {
            c.position
        } else {
            self.cushions.iter().find(|c| c.id == id)?.position
        };
        Some([p.x, p.y, p.z])
    }
    /// `Entity.startRiding` and `removeVehicle`: `entity_mount` at the new
    /// vehicle and `entity_dismount` at the old one, derived from the vehicle
    /// the rider has now and the one it had last tick. `announce` is false
    /// for a rider first seen riding.
    fn mount_events(&mut self, who: Who, vehicle: Option<u32>, announce: bool) {
        let last = self.sculk.mounts.get(&who).copied();
        // Riding nothing, as last tick: nothing to tell or keep.
        if vehicle.is_none() && last.is_none() {
            return;
        }
        let now = vehicle.and_then(|id| self.vehicle_position(id));
        if last.map(|l| l.0) != vehicle {
            if let Some((_, at)) = last {
                let ctx = self.who_context(Some(who), None);
                self.post_game_event("minecraft:entity_dismount", at, ctx);
            }
            if let (true, Some(at)) = (announce, now) {
                let ctx = self.who_context(Some(who), None);
                self.post_game_event("minecraft:entity_mount", at, ctx);
            }
        }
        // A vehicle that is gone keeps the spot it was last seen at.
        let kept = last.filter(|l| Some(l.0) == vehicle).map(|l| l.1);
        match (vehicle, now.or(kept)) {
            (Some(id), Some(at)) => {
                self.sculk.mounts.insert(who, (id, at));
            }
            _ => {
                self.sculk.mounts.remove(&who);
            }
        }
    }
    fn in_water_at(&self, at: [f64; 3]) -> bool {
        let (x, y, z) = (
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        );
        self.res.facts().get(self.world.block(x, y, z)).fluid
            == horizon_client::blocks::Fluid::Water
    }
    /// `Entity.checkSupportingBlock`: the block under this box closest to the
    /// entity, for living callers that still query their current footprint.
    pub(in crate::game) fn supporting_block(
        &self,
        position: Vec3,
        bounds: Aabb,
    ) -> Option<BlockPos> {
        let (min, max) = (bounds.min_position(), bounds.max_position());
        let foot = Aabb::new(
            Vec3::new(min.x, min.y - 1.0e-6, min.z),
            Vec3::new(max.x, min.y, max.z),
        );
        let mut scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        horizon_world::ground_support::find_supporting_block(
            &mut scene,
            horizon_world::collision_context::CollisionContext::position(position.y),
            position,
            foot,
            1_000_000,
        )
        .ok()
        .flatten()
    }
    /// `Entity.mainSupportingBlockPos` of a player or mob on the ground.
    fn main_support(&mut self, who: Who) -> Option<BlockPos> {
        match who {
            Who::Player => self.player.as_ref()?.ground.supporting_block,
            Who::Mob(id) => {
                let slot = self.mob_slot(id)?;
                let mob = &self.mobs[slot];
                self.supporting_block(mob.position, mob.bounds())
            }
        }
    }
    /// `Entity.move`'s emission: footsteps, swimming, landing and splashes.
    fn entity_motion_events(
        &mut self,
        who: Who,
        at: [f64; 3],
        on_ground: bool,
        in_water: bool,
        discrete: bool,
        flying: bool,
        warden: bool,
    ) {
        self.sculk_prepare();
        // Standing as it stood with no step due (a mob outside the simulation
        // distance, or one at rest): nothing below would change or be heard.
        if let Some(e) = self.sculk.steps.get(&who)
            && e.last == at
            && e.on_ground == on_ground
            && e.in_water == in_water
            && e.move_dist <= e.next_step
        {
            return;
        }
        let entry = self.sculk.steps.entry(who).or_insert(Steps {
            move_dist: 0.0,
            next_step: 1.0,
            last: at,
            on_ground,
            in_water,
        });
        let previous = *entry;
        entry.last = at;
        entry.on_ground = on_ground;
        entry.in_water = in_water;
        let (dx, dy, dz) = (
            at[0] - previous.last[0],
            at[1] - previous.last[1],
            at[2] - previous.last[2],
        );
        // Entity.checkFallDamage: touching down after falling, with the state
        // of mainSupportingBlockPos (the block's state at getOnPosLegacy without one).
        if on_ground && (!previous.on_ground || dy < -1.0e-6) && dy < 0.0 && !in_water {
            let state = match self.main_support(who) {
                Some(support) => self.world.block(support.x, support.y, support.z),
                None => self.world.block(
                    at[0].floor() as i32,
                    (at[1] - 0.2).floor() as i32,
                    at[2].floor() as i32,
                ),
            };
            self.post_game_event_with("minecraft:hit_ground", at, |g| {
                g.who_context(Some(who), Some(state))
            });
        }
        // Entity.updateInWaterStateAndDoFluidPushing: entering water splashes.
        if in_water && !previous.in_water {
            self.post_entity_event("minecraft:splash", who);
        }
        // Player.getMovementEmission.
        if flying || discrete {
            return;
        }
        let horizontal = ((dx * dx + dz * dz).sqrt() * f64::from(0.6f32)) as f32;
        // Entity.getOnPos without a supporting block. Finding a mob's support
        // waits for a step that is due: this runs for every mob on every tick.
        let unsupported = self.world.block(
            at[0].floor() as i32,
            (at[1] - 1.0e-5).floor() as i32,
            at[2].floor() as i32,
        );
        let climbable = self.state_is(&self.sculk.tables.climbable, unsupported);
        let travelled = if climbable {
            ((dx * dx + dy * dy + dz * dz).sqrt() * f64::from(0.6f32)) as f32
        } else {
            horizontal
        };
        let Some(entry) = self.sculk.steps.get_mut(&who) else {
            return;
        };
        entry.move_dist += travelled;
        let move_dist = entry.move_dist;
        if move_dist <= entry.next_step {
            return;
        }
        // Entity.applyMovementEmissionAndPlaySound: the state at getOnPos, so a
        // carpet and not the block under it.
        let state = match on_ground.then(|| self.main_support(who)).flatten() {
            Some(support) => self.world.block(support.x, support.y, support.z),
            None => unsupported,
        };
        let air = self.res.facts().is_air(state);
        let Some(entry) = self.sculk.steps.get_mut(&who) else {
            return;
        };
        if !air {
            let steps_on_block = on_ground || climbable;
            if steps_on_block {
                entry.next_step = if warden {
                    // Warden.nextStep
                    move_dist + 0.55
                } else {
                    (move_dist as i32).wrapping_add(1) as f32
                };
                self.post_game_event_with("minecraft:step", at, |g| {
                    g.who_context(Some(who), Some(state))
                });
            } else if in_water {
                entry.next_step = (move_dist as i32).wrapping_add(1) as f32;
                self.post_entity_event("minecraft:swim", who);
            }
        }
    }
    /// `Entity.move`'s emission for minecarts and boats: their
    /// `getMovementEmission` is `EVENTS` (`AbstractMinecart`, `AbstractBoat`),
    /// so a moving one posts `step` and `swim` like a walking mob, without
    /// the sounds. Only those in entity-ticking chunks move (`ServerLevel.tick`);
    /// one standing elsewhere just keeps its spot, so a move made meanwhile
    /// (a command) walks nowhere.
    fn tick_vehicle_sculk_events(&mut self) {
        if self.carts.is_empty() && self.boats.is_empty() {
            self.sculk.vehicle_steps.clear();
            return;
        }
        let carts = self.carts.iter().map(|c| VehicleMotion {
            id: c.id,
            at: c.position,
            bounds: c.bounds(),
            support: c.support.supporting_block,
            on_ground: c.on_ground,
            on_rails: c.on_rails,
            in_water: c.in_water,
        });
        let boats = self.boats.iter().map(|b| VehicleMotion {
            id: b.id,
            at: b.position,
            bounds: b.bounds(),
            support: b.support.supporting_block,
            on_ground: b.on_ground,
            on_rails: false,
            in_water: b.in_liquid(),
        });
        let vehicles: Vec<VehicleMotion> = carts.chain(boats).collect();
        let present: FxHashSet<u32> = vehicles.iter().map(|v| v.id).collect();
        self.sculk
            .vehicle_steps
            .retain(|id, _| present.contains(id));
        let ticking = self.entity_ticking_area();
        for v in vehicles {
            let ticked = ticking(v.at.x.floor() as i32, v.at.z.floor() as i32);
            self.vehicle_motion_events(v, ticked);
        }
    }
    /// `Entity.applyMovementEmissionAndPlaySound` with `EVENTS` for a vehicle
    /// that is no passenger, from where it stood when last seen.
    /// `vibrationAndSoundEffectsFromBlock` steps on the block at `getOnPos`
    /// while it is on the ground, on a climbable block or `isOnRails`, so a
    /// minecart rolling on rails steps with the rail as the affected state.
    fn vehicle_motion_events(&mut self, v: VehicleMotion, ticked: bool) {
        let at = [v.at.x, v.at.y, v.at.z];
        let entry = self.sculk.vehicle_steps.entry(v.id).or_insert(Steps {
            move_dist: 0.0,
            next_step: 1.0,
            last: at,
            on_ground: v.on_ground,
            in_water: v.in_water,
        });
        let last = entry.last;
        entry.last = at;
        entry.on_ground = v.on_ground;
        entry.in_water = v.in_water;
        // Standing still adds nothing, and nothing is due after the last step.
        if !ticked || last == at {
            return;
        }
        let (dx, dy, dz) = (at[0] - last[0], at[1] - last[1], at[2] - last[2]);
        self.sculk_prepare();
        // Entity.getOnPos: mainSupportingBlockPos on the ground, else the
        // block 1.0E-5 below the feet.
        let on_pos = v.support.map(|p| [p.x, p.y, p.z]).unwrap_or_else(|| {
            [
                at[0].floor() as i32,
                (v.bounds.min_position().y - f64::from(1.0e-5_f32)).floor() as i32,
                at[2].floor() as i32,
            ]
        });
        let state = self.world.block(on_pos[0], on_pos[1], on_pos[2]);
        let climbable = self.state_is(&self.sculk.tables.climbable, state);
        let travelled = if climbable {
            ((dx * dx + dy * dy + dz * dz).sqrt() * f64::from(0.6f32)) as f32
        } else {
            ((dx * dx + dz * dz).sqrt() * f64::from(0.6f32)) as f32
        };
        let Some(entry) = self.sculk.vehicle_steps.get_mut(&v.id) else {
            return;
        };
        entry.move_dist += travelled;
        let move_dist = entry.move_dist;
        if move_dist <= entry.next_step || self.res.facts().is_air(state) {
            return;
        }
        // A vehicle never swims (`isSwimming`).
        if v.on_ground || climbable || v.on_rails {
            entry.next_step = (move_dist as i32).wrapping_add(1) as f32;
            self.post_game_event_with("minecraft:step", at, |g| {
                g.entity_event_context(v.id, Some(state))
            });
        } else if v.in_water {
            entry.next_step = (move_dist as i32).wrapping_add(1) as f32;
            self.post_game_event_with("minecraft:swim", at, |g| g.entity_event_context(v.id, None));
        }
    }
    /// `LivingEntity.die` with the catalyst's reach: a death event at the
    /// mob's position.
    pub(super) fn sculk_mob_died(&mut self, m: &Mob) {
        let ctx = self.context_of_mob(Some(m), m.id, None);
        self.post_game_event(
            "minecraft:entity_die",
            [m.position.x, m.position.y, m.position.z],
            ctx,
        );
    }
    /// `Entity.kill` for an entity that is no mob (`BlockAttachedEntity.kill`,
    /// `ArmorStand.kill`, `VehicleEntity.destroy`): removed, then
    /// `gameEvent(ENTITY_DIE, attributedTo != null ? attributedTo : this)` at
    /// the entity's position. `by_player`: the player's hit killed it, so the
    /// player is the source. Nonliving self sources have no Who handle;
    /// their listener facts are represented by the default context.
    pub(super) fn entity_killed_event(&mut self, at: [f64; 3], by_player: bool) {
        self.entity_killed_event_by(at, by_player.then_some(super::commands::Target::Player));
    }
    /// `BlockAttachedEntity.kill` / `ArmorStand.kill` with DamageSource.getEntity.
    pub(super) fn entity_killed_event_by(
        &mut self,
        at: [f64; 3],
        source: Option<super::commands::Target>,
    ) {
        self.entity_event_by("minecraft:entity_die", at, source);
    }
    /// `Entity.gameEvent(event, attributedTo)` at `at`, attributed to `source`
    /// (a LAN guest posts as that player), else to the entity itself.
    pub(super) fn entity_event_by(
        &mut self,
        event: &'static str,
        at: [f64; 3],
        source: Option<super::commands::Target>,
    ) {
        use super::commands::Target;
        if let Some(Target::Guest(conn)) = source {
            if self.lan_acting == Some(conn) {
                let ctx = self.player_context(None);
                self.post_game_event(event, at, ctx);
                return;
            }
            let posted = self
                .as_guest(conn, |g| {
                    let ctx = g.player_context(None);
                    g.post_game_event(event, at, ctx);
                })
                .is_some();
            if posted {
                return;
            }
        }
        let who = match source {
            Some(Target::Player) => Some(Who::Player),
            Some(Target::Mob(id)) => Some(Who::Mob(id)),
            _ => None,
        };
        let mut ctx = self.who_context(who, None);
        // A stand is living, but Warden.canTargetEntity explicitly excludes it.
        ctx.living |= matches!(source, Some(Target::Stand(_)));
        self.post_game_event(event, at, ctx);
    }
}

/// `MobEffects.DARKNESS`'s `setBlendDuration(22)`: its fade in, its fade out,
/// and how long before the end the fade out starts.
const DARKNESS_BLEND: i32 = 22;

/// `MobEffectInstance.BlendState.hasEffect` for the darkness effect.
fn darkness_target(e: &EffectInstance) -> f32 {
    if e.ends_within(DARKNESS_BLEND) {
        0.0
    } else {
        1.0
    }
}

/// `MobEffectInstance.BlendState.tick` for the darkness effect: from the
/// (previous, current) factors, the next ones. It fades in and out over 22
/// ticks; with no darkness it is gone.
pub(in crate::game) fn darkness_blend_tick(
    effects: &PlayerEffects,
    (_, current): (f32, f32),
) -> (f32, f32) {
    let next = match effects.get("darkness") {
        Some(e) => {
            let step = 1.0 / DARKNESS_BLEND as f32;
            current + (darkness_target(e) - current).clamp(-step, step)
        }
        None => 0.0,
    };
    (current, next)
}

/// A new darkness instance's `BlendState`: from nothing, or, when the server
/// asked for no blending, at once (`MobEffectInstance.skipBlending`'s
/// `BlendState.setImmediate`).
pub(super) fn darkness_blend_added(e: &EffectInstance, blend: bool) -> (f32, f32) {
    let factor = if blend { 0.0 } else { darkness_target(e) };
    (factor, factor)
}

/// `Bee.isFlapping` (flying, every other tick) and `Bat.isFlapping`
/// (awake, every tenth tick). Bird distance thresholds run in mob movement.
fn flaps(species: Species, resting: bool, on_ground: bool, age: u32) -> bool {
    match species {
        Species::Bee => !on_ground && age.is_multiple_of(2),
        Species::Bat => !resting && age.is_multiple_of(10),
        _ => false,
    }
}

fn event_cause(
    source: Option<EventSource>,
    acting_player: Option<u32>,
    named_player: Option<u32>,
) -> Option<u32> {
    match source {
        // The acting player while a turn runs; else the player the context
        // names by UUID (a guest outside any turn).
        Some(EventSource::Player) => acting_player.or(named_player),
        Some(EventSource::Mob(id) | EventSource::Entity(id)) => Some(id),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::{chunk::Chunk, items::ItemStack, motion::PlayerMotion};
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn vanished_guest_moves_silently_and_can_stand_on_a_sensor() {
        use crate::game::lan_mobs::view_tests::game_of;

        let mut resources = None;
        let (mut game, _received) = game_of(&mut resources, &[(2, "Staff", 8.5)]);
        game.tick_guests();
        let registry = &game.pack.assets.registry;
        let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
        let ore = registry.default_state("minecraft:redstone_ore").unwrap();
        game.sculk_prepare();
        game.world.set(10, 99, 8, sensor).unwrap();
        game.world.set(8, 99, 8, ore).unwrap();
        game.sculk_sync_index();
        let node = mod_api::PermissionNode::new(
            "staff-tools.vanish.see",
            mod_api::PermissionValueType::Boolean,
        );
        let hub = &mut game.lan.as_mut().unwrap().hub;
        assert!(hub.set_node_hidden(2, Some(node)));
        let heard = |game: &mut Game<'_>| {
            game.sculk_entity((10, 99, 8))
                .unwrap()
                .vibration
                .selector
                .current
                .map(|(info, _)| info.event)
        };
        game.as_guest(2, |game| {
            game.player.as_mut().unwrap().ground.on_ground = true;
            game.tick_player_sculk_events();
            assert_eq!(game.world.block(8, 99, 8), ore);
            game.player.as_mut().unwrap().position.x = 10.5;
            game.tick_player_sculk_events();
            game.sculk_step_on_player();
            assert_eq!(heard(game), None);
            assert!(game.lan.as_mut().unwrap().hub.set_node_hidden(2, None));
            game.tick_player_sculk_events();
            assert_eq!(heard(game), None);
            game.sculk_step_on_player();
        })
        .unwrap();
        assert_eq!(heard(&mut game), Some("minecraft:step"));
    }

    /// The X of each particle packet the first of these guests was sent.
    fn particles_from(
        received: &[(u32, std::sync::mpsc::Receiver<horizon_client::lan::Out>)],
    ) -> Vec<f64> {
        use horizon_client::lan::Out;
        use horizon_protocol::{buf::Reader, packets::play::Clientbound};
        std::iter::from_fn(|| received[0].1.try_recv().ok())
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                _ => Vec::new(),
            })
            .filter_map(|body| {
                let mut reader = Reader::new(&body);
                let id = reader.varint().ok()?;
                match Clientbound::decode(id, reader.rest()).ok()? {
                    Clientbound::LevelParticles(p) => Some(p.pos[0]),
                    _ => None,
                }
            })
            .collect()
    }

    /// With a chunk alias a sensor is stored once. Stood on at another alias it hears the step from
    /// there: at full strength, and the particle starts at the feet of who stands on it.
    #[test]
    #[ignore = "daily"]
    fn a_sensor_stood_on_at_another_alias_hears_the_step_where_it_is() {
        use horizon_core::geometry::Vec3;

        for x in [64.0 + 3.5, -64.0 + 3.5] {
            let mut resources = None;
            let (mut game, received) =
                crate::game::lan_mobs::view_tests::game_of(&mut resources, &[(2, "Guest", x)]);
            crate::game::block_entity_anims::repeat_every_4_chunks(&mut game.world);
            let at = Vec3::new(x, 99.5, 8.5);
            game.player.as_mut().unwrap().position = at;
            game.sculk_prepare();
            let sensor = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_sensor")
                .unwrap();
            game.world.set(3, 99, 8, sensor).unwrap();
            game.sculk_sync_index();
            for (_, packets) in &received {
                while packets.try_recv().is_ok() {}
            }
            game.sculk_stand_on(&[Standing::of(EventSource::Player, at)]);
            for _ in 0..4 {
                game.world.game_time += 1;
                game.tick_sculk_block((3, 99, 8), true).unwrap();
            }
            let state = game.world.block(3, 99, 8);
            assert_eq!(game.state_property(state, "power"), Some("15"));
            game.lan_broadcast_effects();
            assert_eq!(particles_from(&received), [x]);
        }
    }

    #[test]
    fn game_event_cause_uses_acting_guest() {
        assert_eq!(
            event_cause(Some(Who::Player.into()), Some(42), None),
            Some(42)
        );
        assert_eq!(event_cause(Some(Who::Player.into()), None, None), None);
        // Nobody acting, but the context names the player by UUID (a guest
        // boat driver's splash): that guest is the cause.
        assert_eq!(
            event_cause(Some(Who::Player.into()), None, Some(42)),
            Some(42)
        );
        // An acting guest still wins over the named one.
        assert_eq!(
            event_cause(Some(Who::Player.into()), Some(7), Some(42)),
            Some(7)
        );
        assert_eq!(
            event_cause(Some(Who::Mob(7).into()), Some(42), None),
            Some(7)
        );
        assert_eq!(
            event_cause(Some(EventSource::Entity(99)), Some(42), None),
            Some(99)
        );
        assert_eq!(event_cause(None, Some(42), Some(42)), None);
    }

    /// `RedStoneOreBlock.useItemOn`: the interact runs unconditionally —
    /// dust and lit in every arm. PASS (placement continues) only for a
    /// block item whose placement cell can be replaced; a solid cell or a
    /// non-block item answers SUCCESS instead.
    #[test]
    #[ignore = "daily"]
    fn redstone_ore_passes_only_when_the_held_block_can_be_placed() {
        use mod_api::InteractionResult;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            // The dust limiter drops particles past 32 blocks of the camera.
            game.particles.camera = [1.5, 65.5, 1.5];
            let registry = &game.pack.assets.registry;
            let ore = registry.default_state("minecraft:redstone_ore").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            let air = registry.default_state("minecraft:air").unwrap();
            let lit = |game: &Game<'_>| {
                game.pack
                    .assets
                    .registry
                    .state(game.world.block(1, 64, 1))
                    .and_then(|s| s.properties.get("lit").cloned())
                    == Some("true".into())
            };
            let click = |game: &mut Game<'_>, held: &ItemStack| {
                game.particles.clear();
                let answer = game
                    .use_redstone_ore(
                        [1, 64, 1],
                        [0, 1, 0],
                        [1.5, 65.0, 1.5],
                        false,
                        false,
                        Some(held),
                    )
                    .unwrap();
                // Spawned dust queues in the engine until its next tick.
                let level = horizon_client::particles::ParticleLevel {
                    world: &game.world,
                    facts: game.res.facts(),
                    collision: game.collision,
                    player: None,
                    cached_chunk: std::cell::Cell::new(None),
                };
                game.particles.tick(&level);
                (answer, !game.particles.is_empty())
            };
            let block_item = ItemStack::new("minecraft:stone", 1);
            let stick = ItemStack::new("minecraft:stick", 1);
            game.world.set(1, 64, 1, ore).unwrap();
            assert_eq!(
                click(game, &block_item),
                (Some(InteractionResult::Pass), true),
                "air above: interact lights and dusts, then passes to placement"
            );
            assert!(lit(game), "the interact lit the ore even on the PASS arm");

            game.world.set(1, 64, 1, ore).unwrap();
            game.world.set(1, 65, 1, stone).unwrap();
            assert_eq!(
                click(game, &block_item),
                (Some(InteractionResult::Success), true),
                "a solid cell above cannot take the block: SUCCESS, still lit and dusted"
            );
            assert!(lit(game), "the ore lit");

            game.world.set(1, 64, 1, ore).unwrap();
            game.world.set(1, 65, 1, air).unwrap();
            assert_eq!(
                click(game, &stick),
                (Some(InteractionResult::Success), true),
                "a non-block item: SUCCESS, lit and dusted whatever stands above"
            );
            assert!(lit(game), "the ore lit");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn world_tag_reload_changes_sensor_events_and_loot_membership() {
        use horizon_world::loot::{LootData, LootTags};
        use serde_json::json;
        use std::fs;

        with_game(|game| {
            let temp = tempfile::tempdir().unwrap();
            game.options.dedicated = Some(Vec::new());
            game.world_root = temp.path().to_owned();
            let write = |path: &str, value: serde_json::Value| {
                let file = temp.path().join(path);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, value.to_string()).unwrap();
            };
            for pack in ["base", "upper"] {
                write(
                    &format!("datapacks/{pack}/pack.mcmeta"),
                    json!({"pack":{"description":"tag fixture"}}),
                );
            }
            write(
                "datapacks.json",
                json!({"enabled":["file/base", "file/upper"],"disabled":[]}),
            );
            let loot_kinds = [
                ("block", "stone", "dirt"),
                ("fluid", "water", "lava"),
                ("entity_type", "pig", "parrot"),
                ("enchantment", "silk_touch", "sharpness"),
                ("instrument", "sing_goat_horn", "ponder_goat_horn"),
                ("damage_type", "cramming", "drown"),
                ("worldgen/biome", "desert", "plains"),
                ("worldgen/structure", "fortress", "stronghold"),
                ("item", "apple", "stick"),
            ];
            for (kind, removed, kept) in
                loot_kinds
                    .into_iter()
                    .chain([("game_event", "step", "swim")])
            {
                let tag = if kind == "game_event" {
                    "vibrations"
                } else {
                    "sample"
                };
                write(
                    &format!("datapacks/base/data/minecraft/tags/{kind}/{tag}.json"),
                    json!({"replace":true,"values":[removed,"#fixture:nested"]}),
                );
                write(
                    &format!("datapacks/base/data/fixture/tags/{kind}/nested.json"),
                    json!({"values":[{"id":kept,"required":false},{"id":"fixture:unknown","required":false}]}),
                );
                write(
                    &format!("datapacks/upper/data/minecraft/tags/{kind}/{tag}.json"),
                    json!({"remove":[removed],"values":[{"id":"#fixture:missing","required":false}]}),
                );
                write(
                    &format!("datapacks/upper/data/fixture/tags/{kind}/broken.json"),
                    json!({"values":[kept,"#fixture:missing"]}),
                );
            }
            game.open_world_datapacks(&[]).unwrap();
            let loot = LootData::load(
                &game.options.resources,
                &game.pack_files(),
                game.res.item_defaults(),
            )
            .unwrap();
            for (kind, _, kept) in loot_kinds {
                assert_eq!(
                    loot.members(kind, "minecraft:sample"),
                    [format!("minecraft:{kept}")],
                    "{kind}"
                );
                assert!(loot.members(kind, "fixture:broken").is_empty(), "{kind}");
            }
            game.sculk_prepare();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let sensor = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_sensor")
                .unwrap();
            game.world.set(1, 64, 1, sensor).unwrap();
            game.sculk_sync_index();
            let pos = [3.5, 64.0, 1.5];
            for event in ["minecraft:step", "minecraft:block_place"] {
                game.post_game_event(event, pos, Context::default());
                assert!(
                    game.sculk_entity((1, 64, 1))
                        .unwrap()
                        .vibration
                        .selector
                        .current
                        .is_none()
                );
            }
            game.post_game_event("minecraft:swim", pos, Context::default());
            let selected = &mut game
                .sculk_entity((1, 64, 1))
                .unwrap()
                .vibration
                .selector
                .current;
            assert_eq!(selected.take().unwrap().0.event, "minecraft:swim");
            write(
                "datapacks/upper/data/minecraft/tags/game_event/vibrations.json",
                json!({"replace":true,"values":["step"]}),
            );
            game.reload_datapacks(true, &[]).unwrap();
            game.post_game_event("minecraft:step", pos, Context::default());
            assert_eq!(
                game.sculk_entity((1, 64, 1))
                    .unwrap()
                    .vibration
                    .selector
                    .current
                    .as_ref()
                    .unwrap()
                    .0
                    .event,
                "minecraft:step"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn dropped_wool_dampens_its_own_vibrations() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.sculk_prepare();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let sensor = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_sensor")
                .unwrap();
            game.world.set(1, 64, 1, sensor).unwrap();
            game.sculk_sync_index();
            game.spawn_item(
                ItemStack::new("minecraft:white_wool", 1),
                [3.5, 64.0, 1.5],
                [0.0; 3],
                0,
            );
            let id = game.dropped[0].id;
            let entity = game.entity(id).unwrap();
            assert!(game.entity_game_event(entity, "minecraft:step"));
            assert!(
                game.sculk_entity((1, 64, 1))
                    .unwrap()
                    .vibration
                    .selector
                    .current
                    .is_none()
            );
            game.dropped[0].stack = ItemStack::new("minecraft:stone", 1);
            assert!(game.entity_game_event(entity, "minecraft:step"));
            let (info, _) = game
                .sculk_entity((1, 64, 1))
                .unwrap()
                .vibration
                .selector
                .current
                .unwrap();
            assert_eq!(info.source, Some(EventSource::Entity(id)));
            game.sculk_entity((1, 64, 1))
                .unwrap()
                .vibration
                .selector
                .current = None;
            game.projectile_landed_event(123, Some(Who::Player), [3.5, 64.0, 1.5]);
            let (info, _) = game
                .sculk_entity((1, 64, 1))
                .unwrap()
                .vibration
                .selector
                .current
                .unwrap();
            assert_eq!(info.source, Some(EventSource::Entity(123)));
            assert_eq!(info.owner, Some(Who::Player));
        });
    }

    /// `MobEffectUtil.addEffectToPlayersAround` spares a player allied to the
    /// source: a warden's darkness does not land on its own team, while a
    /// shrieker's sourceless darkness (source null) lands on everyone.
    #[test]
    #[ignore = "daily"]
    fn a_warden_spares_its_allies_the_darkness() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            let warden_kind = game
                .res
                .mob_types()
                .get("minecraft:warden")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(77, warden_kind, Vec3::new(0.5, 64.0, 0.5), 0.0));
            let words = [0, 0, 0, 77];
            game.persist.uuids.insert(77, words);
            game.score.board.add_team("red");
            let player_name = game.acting_player_name().to_owned();
            assert!(game.score.board.add_to_team(&player_name, "red"));
            assert!(
                game.score
                    .board
                    .add_to_team(&crate::save::uuid_text(words), "red")
            );
            let at = [0.5, 64.0, 0.5];
            game.apply_darkness(at, 20.0, Some(77));
            assert!(
                game.potions.effects.get("darkness").is_none(),
                "a player on the warden's team is spared"
            );
            game.apply_darkness(at, 20.0, None);
            assert!(
                game.potions.effects.get("darkness").is_some(),
                "a sourceless shrieker darkness still lands"
            );
        });
    }

    /// `ServerExplosion.explode` posts `explode` from the wind charge, with its
    /// shooter as the projectile's owner; the sensor that hears it relays
    /// both (`SculkSensorBlock.activate`), so the shrieker beside it answers
    /// the player (`SculkShriekerBlockEntity.tryGetPlayer`).
    #[test]
    #[ignore = "daily"]
    fn a_players_wind_charge_blast_sets_off_a_shrieker_through_a_sensor() {
        use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.sculk_prepare();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
            let shrieker = registry.default_state("minecraft:sculk_shrieker").unwrap();
            game.world.set(1, 64, 1, sensor).unwrap();
            game.world.set(3, 64, 1, shrieker).unwrap();
            game.sculk_sync_index();

            let at = Vec3::new(6.5, 64.0, 1.5);
            let mut charge = Projectile::new(ProjectileKind::WindCharge, at, Some(Who::Player));
            charge.id = 900;
            charge.previous = at;
            game.wind_charge_hit(
                &charge,
                Hit::Block {
                    pos: [6, 63, 1],
                    at,
                    face: [0, 1, 0],
                },
            )
            .unwrap();
            let (info, _) = game
                .sculk_entity((1, 64, 1))
                .unwrap()
                .vibration
                .selector
                .current
                .unwrap();
            assert_eq!(info.event, "minecraft:explode");
            assert_eq!(info.source, Some(EventSource::Entity(900)));
            assert_eq!(info.owner, Some(Who::Player));

            for _ in 0..20 {
                game.world.game_time += 1;
                game.tick_sculk_block((1, 64, 1), true).unwrap();
                game.tick_sculk_block((3, 64, 1), true).unwrap();
            }
            let state = game.world.block(3, 64, 1);
            assert!(
                game.shrieker_shrieking(state),
                "the shrieker answers the player"
            );
        });
    }

    /// Places a sculk sensor at (6, 64, 4), moves the vehicle the test put in
    /// the level 0.4 blocks along x each tick from x 0.5 at height `y`, and
    /// returns what the sensor heard: the event and its source.
    fn vehicle_heard(
        game: &mut Game<'_>,
        y: f64,
        moved: impl Fn(&mut Game<'_>, Vec3),
    ) -> Option<(&'static str, Option<EventSource>)> {
        let sensor = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_sensor")
            .unwrap();
        game.world.set(6, 64, 4, sensor).unwrap();
        game.sculk_sync_index();
        for tick in 0..10 {
            moved(game, Vec3::new(0.5 + 0.4 * f64::from(tick), y, 1.5));
            game.tick_entity_events();
        }
        game.sculk_entity((6, 64, 4))
            .unwrap()
            .vibration
            .selector
            .current
            .map(|(info, _)| (info.event, info.source))
    }

    /// `AbstractMinecart.getMovementEmission` is `EVENTS` and `isOnRails`
    /// counts as stepping: a cart rolling on rails is heard as `step`.
    #[test]
    #[ignore = "daily"]
    fn a_minecart_rolling_on_rails_steps_for_a_sensor() {
        use horizon_gameplay::minecarts::{CartKind, Minecart};

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.sculk_prepare();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let (stone, rail) = {
                let registry = &game.pack.assets.registry;
                (
                    registry.default_state("minecraft:stone").unwrap(),
                    registry.default_state("minecraft:rail").unwrap(),
                )
            };
            for x in 0..8 {
                game.world.set(x, 63, 1, stone).unwrap();
                game.world.set(x, 64, 1, rail).unwrap();
            }
            let mut cart = Minecart::new(71, CartKind::Rideable, Vec3::new(0.5, 64.0625, 1.5));
            cart.on_rails = true;
            game.carts.push(cart);
            let heard = vehicle_heard(game, 64.0625, |game, at| {
                game.carts.update(0, |c| c.position = at);
            });
            assert_eq!(
                heard,
                Some(("minecraft:step", Some(EventSource::Entity(71))))
            );
        });
    }

    /// Multi-level servers swap sculk state between levels every tick
    /// (`swap_level` unprimes both), so priming must not reset vehicle
    /// steps: a cart rolling on rails keeps accumulating travel across
    /// swaps and its steps still reach the sensor.
    #[test]
    #[ignore = "daily"]
    fn a_minecart_keeps_its_sculk_steps_across_level_swaps() {
        use horizon_gameplay::minecarts::{CartKind, Minecart};

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.sculk_prepare();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let (stone, rail) = {
                let registry = &game.pack.assets.registry;
                (
                    registry.default_state("minecraft:stone").unwrap(),
                    registry.default_state("minecraft:rail").unwrap(),
                )
            };
            for x in 0..8 {
                game.world.set(x, 63, 1, stone).unwrap();
                game.world.set(x, 64, 1, rail).unwrap();
            }
            let sensor = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_sensor")
                .unwrap();
            game.world.set(6, 64, 4, sensor).unwrap();
            game.sculk_sync_index();
            let mut cart = Minecart::new(71, CartKind::Rideable, Vec3::new(0.5, 64.0625, 1.5));
            cart.on_rails = true;
            game.carts.push(cart);
            game.spawn_item(
                ItemStack::new("minecraft:stone", 1),
                [0.5, 70.0, 0.5],
                [0.0; 3],
                0,
            )
            .unwrap();
            game.dropped[0].fall_distance = 4.0;

            // Another level's sculk state, ticked between this level's
            // ticks: every swap unprimes, so each tick here re-primes.
            let mut other = SculkState::default();
            for tick in 0..10 {
                game.sculk_prime_if_listening();
                game.carts.update(0, |c| {
                    c.position = Vec3::new(0.5 + 0.4 * f64::from(tick), 64.0625, 1.5)
                });
                game.tick_entity_events();
                game.sculk.swap_level(&mut other);
                game.sculk_prime_if_listening();
                game.sculk.swap_level(&mut other);
            }
            assert_eq!(
                game.dropped[0].fall_distance, 4.0,
                "priming across swaps keeps the item's pending fall"
            );
            let (info, _) = game
                .sculk_entity((6, 64, 4))
                .unwrap()
                .vibration
                .selector
                .current
                .expect("the sensor heard the rolling cart across level swaps");
            assert_eq!(info.event, "minecraft:step");
            assert_eq!(info.source, Some(EventSource::Entity(71)));
            assert!(
                game.sculk.vehicle_steps[&71].next_step > 2.0,
                "travel accumulated across swaps through earned steps: {:?}",
                game.sculk.vehicle_steps[&71]
            );
        });
    }

    /// `AbstractBoat.getMovementEmission` is `EVENTS` too: a boat moving on
    /// water, neither on the ground nor on rails, is heard as `swim`.
    #[test]
    #[ignore = "daily"]
    fn a_boat_moving_on_water_swims_for_a_sensor() {
        use horizon_gameplay::boats::{Boat, Status};

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.sculk_prepare();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let water = game
                .pack
                .assets
                .registry
                .default_state("minecraft:water")
                .unwrap();
            for x in 0..8 {
                for z in 0..3 {
                    game.world.set(x, 64, z, water).unwrap();
                }
            }
            let mut boat = Boat::new(72, "oak".into(), Vec3::new(0.5, 64.5, 1.5), 0.0);
            boat.status = Status::InWater;
            game.boats.push(boat);
            let heard = vehicle_heard(game, 64.5, |game, at| {
                game.boats.update(0, |b| b.position = at);
            });
            assert_eq!(
                heard,
                Some(("minecraft:swim", Some(EventSource::Entity(72))))
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn sculk_step_on_skips_empty_index_and_detects_sensor_steps() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.sculk_prepare();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let mut player = PlayerMotion::new(game.motion, Vec3::new(1.5, 65.0, 1.5)).unwrap();
            player.ground.on_ground = true;
            game.player = Some(player);
            let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut mob = Mob::new(1, pig_kind, Vec3::new(2.5, 65.0, 2.5), 0.0);
            mob.on_ground = true;
            game.mobs.push(mob);
            assert!(game.sculk.index.set.is_empty());
            game.sculk_step_on();

            let sensor = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_sensor")
                .unwrap();
            game.world.set(1, 64, 1, sensor).unwrap();
            game.sculk_sync_index();
            assert!(!game.sculk.index.set.is_empty());

            game.sculk_step_on_player();
            let (info, _) = game
                .sculk_entity((1, 64, 1))
                .unwrap()
                .vibration
                .selector
                .current
                .unwrap();
            assert_eq!(info.event, "minecraft:step");
            assert_eq!(info.source, Some(Who::Player.into()));
        });
    }

    /// #14221: with no sculk listener anywhere, the entity tick drops
    /// every tracker (nothing grows, nothing replays) while the warden
    /// tracker still ticks. Placing a sensor and priming at tick start
    /// baselines the trackers from the entities' own counters before
    /// anything moves, so the very next step lands exactly where
    /// vanilla's `moveDist`/`nextStep` put it and is heard, and standing
    /// on a sensor is heard at once.
    #[test]
    #[ignore = "daily"]
    fn idle_sculk_tick_drops_trackers_and_a_placed_sensor_primes_steps() {
        with_game(|game| {
            step_on_world(game);
            game.player.as_mut().unwrap().position = Vec3::new(1.5, 65.0, 1.5);
            game.player.as_mut().unwrap().ground.on_ground = true;
            // A stone floor for the pig to walk on (the sensor replaces
            // one block of it below).
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            for x in 0..9 {
                game.world.set(x, 64, 2, stone).unwrap();
            }
            let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut pig = Mob::new(1, pig_kind, Vec3::new(5.5, 65.0, 2.5), 0.0);
            pig.on_ground = true;
            // The pig's own movement emission advanced its counters while
            // it walked (as its tick does), just short of a step.
            pig.ai.steps.move_dist = 0.9;
            pig.ai.steps.next_step = 1.0;
            game.next_entity = pig.id;
            game.mobs.push(pig);
            // Stale tracker entries from an earlier stretch with a listener.
            game.sculk.steps.insert(
                Who::Mob(1),
                Steps {
                    move_dist: 41.0,
                    next_step: 42.0,
                    last: [0.0, 0.0, 0.0],
                    on_ground: false,
                    in_water: false,
                },
            );
            game.sculk.damaged.insert(1, 7);
            game.sculk.mounts.insert(Who::Mob(1), (99, [0.0, 0.0, 0.0]));
            // An item finishes a fall while no listener is present.
            game.spawn_item(
                ItemStack::new("minecraft:stone", 1),
                [7.5, 65.0, 2.5],
                [0.0; 3],
                0,
            )
            .unwrap();
            game.dropped[0].fall_distance = 4.0;
            game.ticked_entities_through = u32::MAX;
            game.tick_items();
            game.sculk.tracker.cooldown_ticks = 3;
            assert!(game.sculk.index.set.is_empty());

            for _ in 0..2 {
                game.tick_sculk_entities();
            }
            assert!(game.sculk.steps.is_empty(), "no steps tracked while idle");
            assert!(game.sculk.damaged.is_empty(), "no hits tracked while idle");
            assert!(game.sculk.mounts.is_empty(), "no mounts tracked while idle");
            assert_eq!(
                game.dropped[0].fall_distance, 0.0,
                "the idle landing is over"
            );
            assert!(!game.sculk.trackers_primed);
            assert_eq!(
                game.sculk.tracker.cooldown_ticks, 1,
                "the warden tracker itself still ticks down while idle"
            );

            let registry = &game.pack.assets.registry;
            let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
            game.world.set(1, 64, 1, sensor).unwrap();
            game.world.set(2, 64, 2, sensor).unwrap();
            game.sculk_sync_index();
            // Tick start, as `tick_world` does it before anything moves:
            // baselines are start-of-tick state, so this tick's movement
            // is still posted by the scan at its end.
            game.sculk_prime_if_listening();
            assert!(game.sculk.trackers_primed, "activation primes the trackers");
            assert_eq!(
                game.sculk.steps[&Who::Mob(1)].move_dist,
                0.9,
                "primed from the pig's own counter, before it moves"
            );
            assert_eq!(
                game.sculk.damaged[&1], 0,
                "hits already taken are baselined, not replayed"
            );
            game.tick_sculk_entities();
            let (info, _) = game
                .sculk_entity((1, 64, 1))
                .unwrap()
                .vibration
                .selector
                .current
                .expect("standing on the new sensor is heard at once");
            assert_eq!(info.event, "minecraft:step");
            assert_eq!(info.source, Some(Who::Player.into()));
            assert!(
                game.sculk_entity((2, 64, 2))
                    .unwrap()
                    .vibration
                    .selector
                    .current
                    .is_none(),
                "the pig has not stepped yet: its sensor heard nothing"
            );

            // The pig walks the rest of the metre its own counter had due.
            // It never stands on the sensor at (2, 64, 2), so a vibration
            // there can only be this tick's motion event — posted because
            // priming ran before the move, not after it.
            game.mobs.update(0, |m| m.position.x += 0.2);
            game.tick_sculk_entities();
            let pig_steps = game.sculk.steps[&Who::Mob(1)];
            assert!(
                pig_steps.move_dist > 1.0,
                "walked past the primed threshold: {pig_steps:?}"
            );
            assert_eq!(pig_steps.next_step, 2.0, "the step was earned and posted");
            let (info, _) = game
                .sculk_entity((2, 64, 2))
                .unwrap()
                .vibration
                .selector
                .current
                .expect("the pig's sensor heard it");
            assert_eq!(info.event, "minecraft:step");
            assert_eq!(info.source, Some(Who::Mob(1).into()));
        });
    }

    /// Redstone ore lit by standing on it needs no sculk listener: a mob
    /// on ore lights it on an otherwise idle tick, as on an active one.
    #[test]
    #[ignore = "daily"]
    fn idle_sculk_tick_still_lights_redstone_ore_under_a_mob() {
        with_game(|game| {
            step_on_world(game);
            let registry = &game.pack.assets.registry;
            let ore = registry.default_state("minecraft:redstone_ore").unwrap();
            game.world.set(2, 64, 2, ore).unwrap();
            let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut pig = Mob::new(1, pig_kind, Vec3::new(2.5, 65.0, 2.5), 0.0);
            pig.on_ground = true;
            game.mobs.push(pig);
            assert!(
                game.sculk.index.set.is_empty(),
                "no sculk listener anywhere"
            );
            assert_eq!(
                game.state_property(game.world.block(2, 64, 2), "lit"),
                Some("false")
            );

            game.tick_sculk_entities();
            assert_eq!(
                game.state_property(game.world.block(2, 64, 2), "lit"),
                Some("true"),
                "the ore under the pig lit while idle"
            );
        });
    }

    /// `Cat.isSteppingCarefully`: while it crouches a cat neither lights the
    /// redstone ore under it, with or without a sculk listener near, nor is
    /// its step heard.
    #[test]
    #[ignore = "daily"]
    fn a_crouching_cat_steps_carefully() {
        use horizon_client::mobs::sync::{CROUCHING, STANDING};

        with_game(|game| {
            step_on_world(game);
            let registry = &game.pack.assets.registry;
            let ore = registry.default_state("minecraft:redstone_ore").unwrap();
            let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
            let kind = game.res.mob_types().get("minecraft:cat").unwrap().clone();
            let mut cat = Mob::new(1, kind, Vec3::new(2.5, 65.0, 2.5), 0.0);
            cat.on_ground = true;
            game.mobs.push(cat);
            for listener in [false, true] {
                if listener {
                    game.world.set(5, 64, 5, sensor).unwrap();
                    game.sculk_sync_index();
                }
                for (pose, lit) in [(CROUCHING, "false"), (STANDING, "true")] {
                    game.world.set(2, 64, 2, ore).unwrap();
                    game.mobs.update(0, |m| m.extra.pose = pose);
                    game.tick_sculk_entities();
                    assert_eq!(
                        game.state_property(game.world.block(2, 64, 2), "lit"),
                        Some(lit),
                        "pose {pose}, listener {listener}"
                    );
                    let step = game.vibration_event(sculk::Listener::Sensor, "minecraft:step");
                    let context = game.mob_context(1, None);
                    assert_eq!(step.valid(&context), pose == STANDING, "pose {pose}");
                }
            }
        });
    }

    /// A grounded test world around chunk (0, 0), with the player standing
    /// off to the side so the chunk is entity-ticking.
    fn step_on_world(game: &mut Game<'_>) {
        game.options.dedicated = Some(Vec::new());
        game.sculk_prepare();
        for x in -2..=2 {
            for z in -2..=2 {
                game.world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 70.0, 8.5)).unwrap());
        game.update_chunk_tickets();
        assert!(game.entity_ticking_area()(1, 1));
    }

    /// `SculkSensorBlock.stepOn` through `Entity.applyEffectsFromBlocks`: a
    /// dropped item and an experience orb lying on a sensor schedule a step,
    /// with the entity as its source.
    #[test]
    #[ignore = "daily"]
    fn items_and_orbs_lying_on_a_sensor_step_on_it() {
        use horizon_client::entities::ExperienceOrb;

        with_game(|game| {
            step_on_world(game);
            let sensor = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_sensor")
                .unwrap();
            game.world.set(1, 64, 1, sensor).unwrap();
            game.world.set(4, 64, 4, sensor).unwrap();
            game.sculk_sync_index();
            let item = game
                .spawn_item(
                    ItemStack::new("minecraft:white_wool", 1),
                    [1.5, 64.5, 1.5],
                    [0.0; 3],
                    0,
                )
                .unwrap();
            game.dropped.last_mut().unwrap().on_ground = true;
            let mut orb = ExperienceOrb::new(9_001, Vec3::new(4.5, 64.5, 4.5), Vec3::ZERO, 3);
            orb.on_ground = true;
            game.orbs.push(orb);

            game.sculk_step_on();
            for (key, id) in [((1, 64, 1), item), ((4, 64, 4), 9_001)] {
                let (info, _) = game
                    .sculk_entity(key)
                    .unwrap()
                    .vibration
                    .selector
                    .current
                    .expect("the entity lying on the sensor is heard");
                assert_eq!(info.event, "minecraft:step");
                assert_eq!(info.source, Some(EventSource::Entity(id)));
            }
        });
    }

    /// `SculkShriekerBlock.stepOn`'s `tryGetPlayer`: an item the player threw
    /// onto a shrieker makes it shriek; an orb, owned by nobody, does not.
    #[test]
    #[ignore = "daily"]
    fn an_item_its_thrower_dropped_on_a_shrieker_sets_it_off() {
        use horizon_client::entities::ExperienceOrb;

        with_game(|game| {
            step_on_world(game);
            let shrieker = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_shrieker")
                .unwrap();
            game.world.set(1, 64, 1, shrieker).unwrap();
            game.sculk_sync_index();
            let shrieking = |game: &Game<'_>| {
                let state = game.world.block(1, 64, 1);
                game.shrieker_shrieking(state)
            };
            let mut orb = ExperienceOrb::new(9_001, Vec3::new(1.5, 64.5, 1.5), Vec3::ZERO, 3);
            orb.on_ground = true;
            game.orbs.push(orb);
            game.sculk_step_on();
            assert!(!shrieking(game), "an orb names no player");

            game.orbs.clear();
            game.spawn_item(
                ItemStack::new("minecraft:stone", 1),
                [1.5, 64.5, 1.5],
                [0.0; 3],
                0,
            )
            .unwrap();
            let thrower = game.acting_uuid();
            let dropped = game.dropped.last_mut().unwrap();
            dropped.on_ground = true;
            dropped.thrower = Some(thrower);
            game.sculk_step_on();
            assert!(shrieking(game), "the thrower's item sets the shrieker off");
        });
    }

    /// `SpawnUtil.trySpawnMob`: a candidate outside the world border is
    /// refused before the mob is created, so a shrieker whose every
    /// candidate is outside a far border summons nothing, while the
    /// same ground inside a wide border summons the warden.
    #[test]
    #[ignore = "daily"]
    fn a_warden_summon_stays_inside_the_world_border() {
        with_game(|game| {
            step_on_world(game);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            for x in -6..=6 {
                for z in -6..=6 {
                    game.world.set(x, 64, z, stone).unwrap();
                }
            }
            let wardens = |game: &Game<'_>| {
                game.mobs
                    .iter()
                    .filter(|m| m.kind.id == "minecraft:warden")
                    .count()
            };
            // A border far from the shrieker: every candidate is outside.
            game.border.set_center([1000.0, 1000.0]);
            game.border.set_size(10.0);
            assert!(!game.try_summon_warden((0, 65, 0), 4));
            assert_eq!(wardens(game), 0);
            // The same ground inside a wide border summons.
            game.border.set_center([0.0, 0.0]);
            game.border.set_size(100.0);
            assert!(game.try_summon_warden((0, 65, 0), 4));
            assert_eq!(wardens(game), 1);
        });
    }

    /// `vanilla_game_event` hears `GameEvent.Context.affectedState`: the state a context
    /// was made with reaches the listener, and a context made with none reads as None.
    #[test]
    #[ignore = "daily"]
    fn vanilla_game_event_carries_the_affected_state() {
        use mod_api::{Hooks, ModEntry, VanillaGameEventEvent};
        use mod_platform::testing::with_mods;
        use std::sync::Mutex;

        struct Heard(Arc<Mutex<Vec<Option<BlockStateId>>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Heard {
            fn vanilla_game_event(
                &self,
                _host: &mut dyn mod_api::ServerHost,
                event: &mut VanillaGameEventEvent<'_>,
            ) -> mod_api::Flow {
                self.0
                    .lock()
                    .unwrap()
                    .push(event.affected_state.map(|state| {
                        crate::game::api_values::TryIntoEngine::try_into_engine(&state, &())
                            .unwrap()
                    }));
                mod_api::Flow::Continue
            }
        }

        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("heard", Box::new(Heard(heard.clone())))].into();
        with_mods(mods, || {
            with_game(|game| {
                let state = BlockStateId(3);
                let placed = game.player_context(Some(state));
                game.post_game_event("minecraft:block_place", [0.5, 64.0, 0.5], placed);
                let stepped = game.who_context(None, None);
                game.post_game_event("minecraft:step", [0.5, 64.0, 0.5], stepped);
            });
        });
        assert_eq!(*heard.lock().unwrap(), vec![Some(BlockStateId(3)), None]);
    }

    /// Each served player keeps a warden spawn tracker of their own
    /// (`ServerPlayer.wardenSpawnTracker`): A setting a shrieker off raises
    /// A's, never B's across the map, and B's own shriek isn't held by A's
    /// cooldown. Each one's tracker ticks once a tick (`ServerPlayer.tick`).
    #[test]
    #[ignore = "daily"]
    fn a_shriek_warns_only_the_served_players_near_it() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let tracker = |game: &Game<'_>, conn: u32| {
                let guests = &game.lan.as_ref().unwrap().hub.guests;
                guests[guests.connection_index(conn).unwrap()].warden
            };
            let raised = |warning_level: i32| WardenSpawnTracker {
                ticks_since_last_warning: 0,
                warning_level,
                cooldown_ticks: 200,
            };
            // A (12) stays by the shrieker; B (13) stands a hundred blocks off.
            let guests = &mut game.lan.as_mut().unwrap().hub.guests;
            let b = guests.connection_index(13).unwrap();
            guests.update(b, |g| {
                g.position = [103.0, 64.0, 5.0];
                g.warden.set_warning_level(2);
            });
            let warned = game
                .as_guest(12, |game| game.try_to_warn((3, 63, 5)))
                .unwrap();
            assert!(warned);
            assert_eq!(tracker(game, 12), raised(1));
            let b_before = WardenSpawnTracker {
                warning_level: 2,
                ..Default::default()
            };
            assert_eq!(tracker(game, 13), b_before, "B is far away");
            // A vibration of B's sets one off by B after B's turn: A's cooldown
            // holds nothing there.
            game.sculk.shrieker = ShriekPlayer::Guest(13);
            assert!(game.try_to_warn((103, 63, 5)));
            game.sculk.shrieker = ShriekPlayer::InPlace;
            assert_eq!(tracker(game, 13), raised(3));
            assert_eq!(tracker(game, 12), raised(1));
            game.tick_guests();
            for conn in [12, 13] {
                let t = tracker(game, conn);
                assert_eq!((t.ticks_since_last_warning, t.cooldown_ticks), (1, 199));
            }
        });
    }

    /// The wardens that hear an event are those in the list when it is
    /// posted, however the list changed since the last one.
    #[test]
    #[ignore = "daily"]
    fn wardens_hear_events_however_the_list_changed_between_them() {
        with_game(|game| {
            game.sculk_prepare();
            let warden = game
                .res
                .mob_types()
                .get("minecraft:warden")
                .cloned()
                .unwrap();
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .cloned()
                .unwrap();
            let at = |x| horizon_core::geometry::Vec3::new(x, 100.0, 0.0);
            let post = |game: &mut Game<'_>| {
                game.post_game_event("minecraft:explode", [0.5, 100.5, 0.5], Context::default());
                let later = game.world.game_time + 1;
                let heard = |m: &mut Mob| {
                    let warden = m.extra.warden.as_mut()?;
                    let heard = warden.vibration.selector.chosen_candidate(later);
                    warden.vibration = Default::default();
                    heard
                };
                let mut ids: Vec<u32> = game
                    .mobs
                    .iter_mut()
                    .filter_map(|m| heard(m).map(|_| m.id))
                    .collect();
                ids.sort_unstable();
                ids
            };
            assert_eq!(post(game), [0u32; 0], "nobody to hear it");
            assert_eq!(post(game), [0u32; 0]);

            game.mobs.push(Mob::new(1, zombie.clone(), at(1.0), 0.0));
            game.mobs.push(Mob::new(2, warden.clone(), at(2.0), 0.0));
            assert_eq!(post(game), [2], "one that joined since");
            assert_eq!(post(game), [2], "and again with nothing changed");

            game.mobs
                .insert(0, Mob::new(3, warden.clone(), at(3.0), 0.0));
            assert_eq!(post(game), [2, 3], "the slots moved");

            let level = game.mobs.lift();
            assert_eq!(post(game), [0u32; 0], "another level's list");
            game.mobs.restore(
                level,
                horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
            );
            assert_eq!(post(game), [2, 3], "this level's again");

            game.mobs.retain(|m| m.id != 3);
            assert_eq!(post(game), [2], "one that left");

            // A write that keeps every slot and makes the zombie's a listener.
            game.mobs[0] = Mob::new(1, warden, at(1.0), 0.0);
            assert_eq!(post(game), [1, 2], "one replaced in its slot");

            game.mobs[0].removed = true;
            game.mobs[0].health = 0.0;
            assert_eq!(post(game), [2], "the dead hear nothing");
        });
    }

    /// Retaining keeps the insertion order and the membership in step.
    #[test]
    fn the_index_retains_in_order() {
        let mut index = Index::default();
        for key in [(5, 0, 0), (40, 1, 0), (6, 2, 17), (-3, 3, 0), (41, 4, 0)] {
            index.insert(key);
        }
        index.retain(|p| p.0 >> 4 != 2 && p.2 >> 4 != 1);
        assert_eq!(index.order, [(5, 0, 0), (-3, 3, 0)]);
        assert!(index.contains(&(5, 0, 0)) && !index.contains(&(41, 4, 0)));
        assert_eq!(index.set.len(), 2);
        index.insert((41, 4, 0));
        assert_eq!(index.iter().last(), Some(&(41, 4, 0)));
    }

    /// The listeners near a point come out as filtering the whole index in
    /// order would give them, through inserts, removals and retains.
    #[test]
    fn listeners_within_a_radius_are_the_filtered_index_in_order() {
        let mut index = Index::default();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: i32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % (2 * n as u64 + 1)) as i32 - n
        };
        for step in 0..3000 {
            let key = (next(70), next(40), next(70));
            match step % 7 {
                0..=3 => index.insert(key),
                4..=5 => {
                    let picked = index
                        .order
                        .get(next(1000).unsigned_abs() as usize % index.order.len().max(1))
                        .copied();
                    if let Some(k) = picked {
                        index.remove(&k);
                    }
                }
                _ if step % 500 == 6 => index.retain(|p| (p.0 ^ p.2) & 3 != 0),
                _ => {}
            }
            let at = [next(80), next(50), next(80)];
            let radius = next(16).abs();
            let expected: Vec<_> = index
                .iter()
                .copied()
                .filter(|p| dist_sqr(at, *p) <= i64::from(radius * radius))
                .collect();
            assert_eq!(
                index.within(at, radius),
                expected,
                "step {step} at {at:?} r {radius}"
            );
        }
        assert!(index.cells.values().map(Vec::len).sum::<usize>() == index.order.len());
    }

    /// A bat flaps every tenth tick while it is not resting, whether it is on
    /// the ground or not; a resting bat never flaps and nothing else does.
    #[test]
    fn a_bat_flaps_every_tenth_tick_unless_it_is_resting() {
        assert!(flaps(Species::Bat, false, false, 0));
        assert!(flaps(Species::Bat, false, true, 10));
        assert!(!flaps(Species::Bat, false, false, 11));
        assert!(!flaps(Species::Bat, true, false, 20), "resting");
        assert!(flaps(Species::Bee, false, false, 4));
        assert!(!flaps(Species::Bee, false, true, 4), "a bee on the ground");
        assert!(!flaps(Species::Bat, false, false, 5));
        assert!(!flaps(Species::Cow, false, false, 0));
    }

    #[test]
    fn centres_and_blocks_agree() {
        assert_eq!(center((1, 2, 3)), [1.5, 2.5, 3.5]);
        assert_eq!(block_of([1.5, 2.5, -0.5]), [1, 2, -1]);
        assert_eq!(dist_sqr([0, 0, 0], (3, 4, 0)), 25);
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_POSTED_EVENTS: std::cell::RefCell<Option<Vec<(&'static str, [f64; 3], Option<Who>)>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod command_damage_listener_tests {
    use super::*;
    use horizon_client::chunk::Chunk;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    fn selected(game: &Game<'_>, key: (i32, i32, i32)) -> Option<(Info, i64)> {
        let Some(BlockEntity::Sculk(sensor)) = game.world.block_entities.get(&key) else {
            panic!("actual command-created sensor must be registered");
        };
        sensor.vibration.selector.current
    }

    #[test]
    #[ignore = "daily"]
    fn command_damage_posts_before_teleport_and_deduplicates_the_scan() {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        for x in 0..=2 {
            game.world
                .chunks
                .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(x, 0))
                .unwrap();
        }
        assert!(game.run_command("forceload add 0 0 47 15"));
        assert!(game.run_command("fill 0 199 0 47 199 15 stone"));
        assert_eq!(
            game.world.block(4, 199, 4),
            game.pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
        );
        let origin = (7, 200, 4);
        let destination = (39, 200, 4);
        for (index, accepted) in [true, false].into_iter().enumerate() {
            if index != 0 {
                assert!(game.run_command("setblock 7 200 4 air strict"));
                assert!(game.run_command("setblock 39 200 4 air strict"));
            }
            let uuid = format!("00000071-0000-0000-0000-{:012x}", index + 1);
            assert!(game.run_command(&format!(
                "summon pig 4.5 200 4.5 {{UUID:[I;113,0,0,{}],Health:10f,NoAI:1b,NoGravity:1b,Invulnerable:{}b,Motion:[0d,0d,0d]}}",
                index + 1, if accepted {0} else {1},
            )));
            let id = game.mobs.last().expect("actual summon must create pig").id;
            assert_eq!(game.uuid_for(id), [113, 0, 0, index as i32 + 1]);
            assert!(game.run_command("setblock 7 200 4 sculk_sensor strict"));
            assert!(game.run_command("setblock 39 200 4 sculk_sensor strict"));
            game.sculk_prepare();
            game.sculk_sync_index();
            assert!(selected(&game, origin).is_none());
            assert!(selected(&game, destination).is_none());
            let before = game.world.game_time;
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert_eq!(mob.species(), Species::Pig);
            assert_eq!(mob.health, 10.0);
            assert!(mob.no_ai && mob.no_gravity);
            assert_eq!(mob.position, Vec3::new(4.5, 200.0, 4.5));
            assert_eq!(
                game.run_command(&format!("damage {uuid} 2 minecraft:cactus")),
                accepted
            );
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert_eq!(mob.health, if accepted { 8.0 } else { 10.0 });
            if accepted {
                let (event, tick) =
                    selected(&game, origin).expect("accepted command hit must already be heard");
                assert_eq!(event.event, "minecraft:entity_damage");
                assert_eq!(event.pos, [4.5, 200.0, 4.5]);
                assert_eq!(
                    event.source,
                    Some(horizon_client_core::who::EventSource::Mob(id))
                );
                assert_eq!(tick, before);
                assert_eq!(game.sculk.damaged.get(&id).copied(), Some(1));
            } else {
                assert!(selected(&game, origin).is_none());
                assert!(!game.sculk.damaged.contains_key(&id));
            }
            assert!(game.run_command(&format!("tp {uuid} 36.5 200 4.5")));
            assert_eq!(game.world.game_time, before);
            assert_eq!(
                game.mobs.iter().find(|m| m.id == id).unwrap().position,
                Vec3::new(36.5, 200.0, 4.5)
            );
            assert!(selected(&game, destination).is_none());
            if accepted {
                assert_eq!(selected(&game, origin).unwrap().0.pos, [4.5, 200.0, 4.5]);
            }
            game.world.game_time += 1;
            game.tick_mob_sculk_events();
            assert!(
                selected(&game, destination).is_none(),
                "end-of-tick scan must not post the old hit again at the moved victim"
            );
        }
    }
}

#[cfg(test)]
mod shriek_capture_tests {
    use super::*;
    use horizon_client::chunk::Chunk;
    use horizon_core::{position::ChunkPos, random::LegacyRandom};
    use horizon_world::level::LevelEvent;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn level_event_shriek_keeps_local_play_and_random_but_not_shared_capture() {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("setblock 4 200 4 sculk_shrieker[waterlogged=false] strict"));
        assert!(game.run_command("setblock 7 200 4 sculk_shrieker[waterlogged=true] strict"));
        assert_eq!(
            game.state_property(game.world.block(4, 200, 4), "waterlogged"),
            Some("false")
        );
        assert_eq!(
            game.state_property(game.world.block(7, 200, 4), "waterlogged"),
            Some("true")
        );
        game.particles.requested = Some(Vec::new());
        game.particles.seed_randoms(6500, 6501, 6502);
        let mut random = LegacyRandom::new(6500);
        let clock = game.world.game_time;
        let mut world_random = game.world.random.clone();
        let effect = "minecraft:block.sculk_shrieker.shriek";
        let before = "minecraft:block.note_block.pling";
        let after = "minecraft:block.amethyst_block.chime";
        game.audio.capture = Some(Vec::new());
        game.audio
            .play_on(4, before, Some([1.5, 200.0, 4.5]), 1.0, 1.0);
        game.level_events.push(LevelEvent::LevelEvent {
            source: None,
            id: 3007,
            pos: BlockPos::new(4, 200, 4),
            data: 0,
        });
        game.process_level_events().unwrap();
        assert_eq!(
            game.audio.heard.get(effect),
            Some(&1),
            "dry effect must still play locally"
        );
        random.next_float(); // Same single pitch draw after the particle requests.
        assert_eq!(
            game.particles.random().next_long(),
            random.next_long(),
            "dry random continuation"
        );
        game.level_events.push(LevelEvent::LevelEvent {
            source: None,
            id: 3007,
            pos: BlockPos::new(7, 200, 4),
            data: 0,
        });
        game.process_level_events().unwrap();
        assert_eq!(
            game.audio.heard.get(effect),
            Some(&1),
            "waterlogged effect stays silent"
        );
        assert_eq!(
            game.particles.random().next_long(),
            random.next_long(),
            "wet branch consumes no pitch draw"
        );
        let requests = game.particles.requested.as_ref().unwrap();
        assert_eq!(requests.len(), 20);
        for (i, (options, position, velocity)) in requests.iter().enumerate() {
            assert_eq!(options.ty, ParticleType::Shriek);
            assert_eq!(options.scale, ((i % 10) * 5) as f32);
            assert_eq!(*position, [if i < 10 { 4.5 } else { 7.5 }, 200.5, 4.5]);
            assert_eq!(*velocity, [0.0; 3]);
        }
        game.audio
            .play_on(4, after, Some([2.5, 200.0, 4.5]), 0.5, 1.25);
        assert_eq!(game.audio.heard.get(before), Some(&1));
        assert_eq!(game.audio.heard.get(after), Some(&1));
        assert_eq!(game.world.game_time, clock);
        assert_eq!(
            game.world.random.next_long(),
            world_random.next_long(),
            "level random continuation"
        );
        let shared = game
            .audio
            .capture
            .as_ref()
            .expect("shared capture restored");
        assert_eq!(
            shared.iter().map(|s| s.event.as_str()).collect::<Vec<_>>(),
            vec![before, after],
            "client-level shriek entered shared capture"
        );
        for (sound, (position, volume, pitch)) in shared.iter().zip([
            ([1.5, 200.0, 4.5], 1.0, 1.0),
            ([2.5, 200.0, 4.5], 0.5, 1.25),
        ]) {
            assert_eq!(
                (sound.position, sound.volume, sound.pitch, sound.source),
                (position, volume, pitch, 4)
            );
            assert_eq!((sound.entity, sound.except_entity), (None, None));
        }
    }

    /// `SculkShriekerBlock.stepOn` → `tryGetPlayer`: a ridden mob sets a
    /// shrieker off only while its rider steers it (`getControllingPassenger`):
    /// not an unsaddled horse or a saddled pig whose rider holds no carrot on a
    /// stick, but the pig once they hold one.
    #[test]
    #[ignore = "daily"]
    fn a_ridden_mob_shrieks_only_for_a_rider_that_steers_it() {
        use crate::game::native_entity_refs::tests::with_game;
        use horizon_client::mobs::equine::Rider;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.sculk_prepare();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let shrieker = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_shrieker")
                .unwrap();
            game.world.set(1, 64, 1, shrieker).unwrap();
            game.sculk_sync_index();
            let at = Vec3::new(1.5, 65.0, 1.5);
            let ridden = |game: &mut Game<'_>, id: u32, kind: &str, saddled: bool| {
                let kind = game.res.mob_types().get(kind).unwrap().clone();
                let mut mob = Mob::new(id, kind, at, 0.0);
                mob.extra.set_saddled(saddled);
                mob.rider = Some(Rider::default());
                game.mobs.push(mob);
            };
            let shrieking = |game: &Game<'_>| game.shrieker_shrieking(game.world.block(1, 64, 1));

            ridden(game, 1, "minecraft:horse", false);
            game.sculk_stand_on(&[Standing::of(EventSource::Mob(1), at)]);
            assert!(!shrieking(game), "nobody steers an unsaddled horse");

            ridden(game, 2, "minecraft:pig", true);
            game.sculk_stand_on(&[Standing::of(EventSource::Mob(2), at)]);
            assert!(
                !shrieking(game),
                "a pig's rider steers only with a carrot on a stick"
            );

            game.mobs[1].rider.as_mut().unwrap().steer = true;
            game.sculk_stand_on(&[Standing::of(EventSource::Mob(2), at)]);
            assert!(shrieking(game), "the pig's rider steers it");
        });
    }
}
// Milking and shearing farm animals; lives here for `TEST_POSTED_EVENTS`.
#[cfg(test)]
#[path = "tests/farm_animal_interaction_tests.rs"]
mod farm_animal_interaction_tests;
