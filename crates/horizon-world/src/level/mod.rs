//! Server-side vanilla block behaviour: `Level.setBlock` with neighbour and
//! shape-update propagation, scheduled block/fluid ticks, random ticks,
//! placement (`getStateForPlacement`) and interaction (`useWithoutItem`).
//!
//! The library is client-agnostic. A game owns its chunk storage and exposes
//! it through [`LevelAccess`]; it also owns one [`Ticks`] per level (scheduled
//! tick queues, the in-flight neighbour-update queue and the random-tick LCG).
//! [`Behaviours`] holds immutable tables loaded once from the pinned client
//! resources (`block-behaviours.json`, `gameplay-facts.json`,
//! `block-tags.json`, `cached-collision.nbt`; see
//! `crates/horizon-prepare`).
//! Hot-path block tags are resolved with the tables; [`Behaviours::tag`]
//! still looks up arbitrary tags by name.
//!
//! # Driving a level
//!
//! Per server tick, in vanilla order (`ServerLevel.tick`). The tick's
//! `handlingTick` ([`Ticks::begin_handling_tick`]) stays up from its first
//! block tick to its last block event (ServerLevel.java:360 sets it, :412
//! clears it), so raise it once per tick, before the phases below, and lower
//! it after the block events: a piston that loses its signal in any of them
//! asks for the block event vanilla asks for (event 2 when the block it pushed
//! is still in flight, `PistonBaseBlock.checkIfExtend`,
//! PistonBaseBlock.java:108). The entities and the block entities tick below
//! :412, outside it, as in vanilla.
//!
//! 1. [`Behaviours::tick_scheduled`] runs due block ticks then fluid ticks
//!    (`blockTicks.tick(time, 65536, ...)`, then `fluidTicks`).
//! 2. For every ticking chunk, [`Behaviours::tick_chunk_random`] performs
//!    `ServerLevel.tickChunk`'s random ticks: for each non-empty section,
//!    `randomTickSpeed` (game rule, default 3) positions are drawn with
//!    `Level.getBlockRandomPos` and randomly-ticking block and fluid states are
//!    ticked. The caller says which sections are randomly ticking when each is
//!    reached (vanilla counts randomly-ticking states per section);
//!    [`Behaviours::random_tick`] ticks a single position.
//! 3. [`Behaviours::run_block_events`] runs queued block events (pistons),
//!    then (after entities) [`Behaviours::tick_block_entities`] advances
//!    moving pistons ([`Ticks::moving_pistons`]).
//! 4. Player actions call [`Behaviours::place_block`] /
//!    [`Behaviours::use_without_item`] / [`Behaviours::destroy_block`].
//!
//! A caller with nothing to do between the block ticks and the block events
//! runs them in one go with [`Behaviours::tick_level_blocks`].
//!
//! Every block mutation goes through [`Behaviours::set_block`] with vanilla's
//! update flags ([`flags`]). The library writes storage only through
//! [`LevelAccess::set_raw`]; the caller updates heightmaps, light, block
//! entities and render meshes for the written position.
//!
//! Side effects the library cannot perform (sounds, particles, item drops,
//! spawning falling-block or TNT entities, growing trees) are reported as
//! [`LevelEvent`]s through [`LevelAccess::emit`], in vanilla call order.
//!
//! Randomness is drawn from [`LevelAccess::random`] (vanilla `level.random`, a
//! `LegacyRandomSource`) in the same order as vanilla.
//!
//! # Integration sketch
//!
//! ```ignore
//! use horizon_world::level::{self, Behaviours, LevelAccess, LevelEvent, PlaceContext, PlacementSource, Ticks, flags};
//!
//! struct GameLevel { chunks: Chunks, random: LegacyRandom, time: i64, events: Vec<LevelEvent> }
//! impl level::BlockEntityNeighbors for GameLevel {}
//! impl LevelAccess for GameLevel {
//!     fn block_state(&self, pos: BlockPos) -> BlockStateId { self.chunks.get(pos) }
//!     fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
//!         let old = self.chunks.set(pos, state)?; // also mark light/heightmap/mesh dirty
//!         Some(old)
//!     }
//!     fn is_loaded(&self, pos: BlockPos) -> bool { self.chunks.contains(pos.chunk()) }
//!     fn random(&mut self) -> &mut LegacyRandom { &mut self.random }
//!     fn game_time(&self) -> i64 { self.time }
//!     fn block_light(&self, pos: BlockPos) -> i32 { self.chunks.block_light(pos) }
//!     fn sky_light(&self, pos: BlockPos) -> i32 { self.chunks.sky_light(pos) }
//!     fn emit(&mut self, event: LevelEvent) { self.events.push(event) }
//! }
//!
//! let registry = level::data::load_registry(&resources)?;
//! let behaviours = Behaviours::load(&registry, &resources)?;
//! let mut ticks = Ticks::new(seed as i32);
//! ticks.add_empty_chunk(chunk_pos)?;          // when a chunk loads (remove_chunk on unload)
//!
//! // Every server tick:
//! level.time += 1;
//! ticks.begin_handling_tick();                // ServerLevel.java:360
//! behaviours.tick_scheduled(&mut level, &mut ticks);
//! for chunk in ticking_chunks {
//!     behaviours.tick_chunk_random(&mut level, &mut ticks, chunk, |level, from| level.next_ticking_section(chunk, from));
//! }
//! behaviours.run_block_events(&mut level, &mut ticks);
//! ticks.end_handling_tick();                  // :412
//! /* tick entities */
//! behaviours.tick_block_entities(&mut level, &mut ticks);
//! for event in level.events.drain(..) { /* play sounds, spawn drops/falling blocks, grow trees */ }
//!
//! // Player actions:
//! behaviours.place_block(&mut level, &mut ticks, &PlaceContext { clicked_pos, face, hit, inside: false,
//!     source: PlacementSource::Player { yaw, pitch, sneaking }, item: "minecraft:oak_stairs".into(), can_use_game_master_blocks: false });
//! let state = level.block_state(pos);
//! let block_hit = horizon_core::geometry::BlockHit { block: pos, direction: face, location: hit, inside: false };
//! behaviours.use_without_item(&mut level, &mut ticks, state, block_hit, player_context);
//! behaviours.player_destroy_block(&mut level, &mut ticks, pos, creative, correct_tool, None);
//! // Falling-block entity landed:
//! behaviours.falling_block_landed(&mut level, &mut ticks, landing_pos, carried_state, false, false);
//! ```
use crate::registry::StateSet;
use crate::{
    dimension_type::DimensionFacts,
    fluid::{FluidBlockBindings, FluidKind, FluidState},
    registry::{BlockRegistry, BlockStateId},
};
use horizon_core::{
    LevelKey,
    geometry::{Aabb, Direction, VoxelShape},
    position::{BlockPos, ChunkPos},
    random::LegacyRandom,
};
use horizon_core::{
    connection_kind::ConnectionKind, dimension::Dimension, neighbour_update::NeighbourUpdate,
};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::Arc,
    sync::RwLock,
};

pub use block_maps::BlockMaps;
pub mod classes;
pub mod data;
pub mod states;
pub mod ticks;

mod block_maps;
mod bonemeal;
mod buckets;
pub mod change_cause;
mod creaking;
mod falling;
mod feature_world;
pub mod flip;
mod fluid_interactions;
mod fluids;
mod growth;
mod hooks;
mod interact;
pub mod pistons;
mod place;
pub mod portal;
pub mod portal_travel;
mod query;
pub(crate) use query::data_2d;
pub mod orientation;
mod rails;
pub use rails::RailShape;
mod redstone;
pub mod removal;
pub mod sculk;
mod shapes;
mod shelf;
pub mod signal_access;
mod signals;
mod speleothem;
mod survive;
mod tick;
mod timeline;
mod update;
mod upgrade_data;
mod weather;

#[cfg(test)]
mod client_write_tests;
#[cfg(test)]
#[path = "tests/connections.rs"]
mod connection_tests;
#[cfg(test)]
mod fertile_tests;
#[cfg(test)]
mod fire_tests;
#[cfg(test)]
mod growth_tests;
#[cfg(test)]
mod infiniburn_tests;
#[cfg(test)]
mod piston_carry_tests;
#[cfg(test)]
mod sculk_vein_water_tests;
#[cfg(test)]
#[path = "tests/state_change.rs"]
mod state_change_tests;
#[cfg(test)]
mod survive_tests;
#[cfg(test)]
mod tests;

pub use bonemeal::{BonemealCheck, TemplateSettings};
pub use buckets::{
    BucketContent, Douse, Drain, FluidChange, FluidWrite, PlacedLiquid, fluid_bucket,
    fluid_empty_sound, fluid_pickup_sound,
};
pub use data::{BlockData, ItemBinding, ItemKind, Named, Props, PushReaction, StateFacts, Tags};
pub use falling::Landing;
pub use fluids::{
    fluid_can_be_replaced_with, fluid_drip_particle, fluid_explosion_resistance,
    fluid_randomly_ticks, fluid_tick_delay,
};
pub use hooks::feet_can_tilt_big_dripleaf;

/// A write a block's part asks for when an entity is inside it (`Block.entityInside`'s
/// own `setBlockAndUpdate` or `destroyBlock`), at the block the entity touched. The
/// level applies each once the entity's batch has ticked, in the order asked, if the
/// block is still the state the entity touched: the same contract as [`LandingWrite`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InsideWrite {
    /// `Level.setBlockAndUpdate(pos, state)`: a pressure plate a part pressed.
    SetBlock(BlockStateId),
    /// `Level.destroyBlock(pos, drop)`: the block gone, with its drops or without.
    DestroyBlock {
        /// Whether the block drops its resources.
        drop: bool,
    },
}
/// A write a block's part asks for when an entity lands on it (`Block.fallOn`'s own
/// `setBlockAndUpdate` or `destroyBlock`), at the block the entity landed on. The level
/// applies each once the entity's batch has ticked, in the order asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LandingWrite {
    /// `Level.setBlockAndUpdate(pos, state)`: farmland turned to dirt.
    SetBlock(BlockStateId),
    /// `Level.destroyBlock(pos, drop)`: a turtle egg broken, with its drops or without.
    DestroyBlock {
        /// Whether the block drops its resources.
        drop: bool,
    },
}
pub use interact::{InteractionResult, PlayerContext, PlayerEffect, UseBranch, hit_slot};
pub use pistons::{BlockEventData, MovingPiston};
pub use place::{
    PlaceContext, PlaceOutcome, PlacementContext, PlacementPreview, PlacementSource,
    ReviewedPlacement,
};
pub use portal::PortalShape;
pub use states::{BlockId, PropKey, StateTable};
pub use tick::{Precipitation, PrecipitationKind, RandomTickMask, RandomTickMaskUpdate};
pub use ticks::Ticks;
pub use upgrade_data::UpgradeData;

/// `Block.UPDATE_*` flags accepted by [`Behaviours::set_block`].
pub mod flags {
    pub const UPDATE_NEIGHBORS: i32 = 1;
    pub const UPDATE_CLIENTS: i32 = 2;
    pub const UPDATE_INVISIBLE: i32 = 4;
    /// Read only by a client's level, which rebuilds the section at once.
    pub const UPDATE_IMMEDIATE: i32 = 8;
    pub const UPDATE_KNOWN_SHAPE: i32 = 16;
    pub const UPDATE_SUPPRESS_DROPS: i32 = 32;
    pub const UPDATE_MOVE_BY_PISTON: i32 = 64;
    pub const UPDATE_SKIP_SHAPE_UPDATE_ON_WIRE: i32 = 128;
    pub const UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS: i32 = 256;
    pub const UPDATE_SKIP_ON_PLACE: i32 = 512;
    pub const UPDATE_NONE: i32 = 260;
    pub const UPDATE_ALL: i32 = 3;
    pub const UPDATE_ALL_IMMEDIATE: i32 = 11;
    pub const UPDATE_SKIP_ALL_SIDEEFFECTS: i32 = 816;
    /// `Block.UPDATE_LIMIT`, the recursion budget of shape updates.
    pub const UPDATE_LIMIT: i32 = 512;
}

/// The sea level of a built-in level (a custom level gets the Overworld's).
pub fn vanilla_sea_level(level: LevelKey) -> i32 {
    match level {
        LevelKey::NETHER => 32,
        LevelKey::END => 0,
        _ => 63,
    }
}

/// The sea level each level's generator builds with (`ChunkGenerator.getSeaLevel`), by level key.
/// Filled when a world opens from the noise settings its data packs replace (`set_sea_levels`),
/// and by each level's generator as it opens (`register_sea_level`).
static SEA_LEVELS: std::sync::LazyLock<RwLock<HashMap<LevelKey, i32>>> =
    std::sync::LazyLock::new(Default::default);

/// Tectonic's snow-start offset for each loaded level. A missing entry keeps
/// vanilla's `sea_level + 17` rule.
static TECTONIC_SNOW_START_OFFSETS: std::sync::LazyLock<RwLock<HashMap<LevelKey, i32>>> =
    std::sync::LazyLock::new(Default::default);
/// Whether the client is currently reading levels from an external server.
/// Client queries must not reuse local world-generation settings for a server
/// level with the same dimension key; the underlying local table stays intact
/// for any integrated world that is still running.
static EXTERNAL_CLIENT_SESSION: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn sea_levels_mut() -> std::sync::RwLockWriteGuard<'static, HashMap<LevelKey, i32>> {
    SEA_LEVELS.write().unwrap_or_else(|e| e.into_inner())
}

fn tectonic_snow_start_offsets_mut() -> std::sync::RwLockWriteGuard<'static, HashMap<LevelKey, i32>>
{
    TECTONIC_SNOW_START_OFFSETS
        .write()
        .unwrap_or_else(|e| e.into_inner())
}

/// Replaces every registered Tectonic snow-start offset as a world opens.
pub fn set_tectonic_snow_start_offsets(levels: Vec<(LevelKey, i32)>) {
    *tectonic_snow_start_offsets_mut() = levels.into_iter().collect();
}

/// Registers a loaded level's Tectonic snow-start offset, or clears it when
/// the level has no converted Tectonic setting.
pub fn register_tectonic_snow_start_offset(level: LevelKey, offset: Option<i32>) {
    let mut levels = tectonic_snow_start_offsets_mut();
    if let Some(offset) = offset {
        levels.insert(level, offset);
    } else {
        levels.remove(&level);
    }
}

/// Removes a level's Tectonic snow-start offset when the level is unpublished.
pub fn remove_tectonic_snow_start_offset(level: LevelKey) {
    tectonic_snow_start_offsets_mut().remove(&level);
}

/// The loaded level's Tectonic snow-start offset, if one is configured.
pub fn tectonic_snow_start_offset_of(level: LevelKey) -> Option<i32> {
    TECTONIC_SNOW_START_OFFSETS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&level)
        .copied()
}

/// Marks whether client-side levels currently come from an external server.
/// Integrated connections leave local world settings available to both sides.
pub fn set_external_client_session(external: bool) {
    EXTERNAL_CLIENT_SESSION.store(external, std::sync::atomic::Ordering::Relaxed);
}

/// The offset for a level the client is showing, if it belongs to a local
/// world. An external server owns its worldgen settings and does not use a
/// same-key setting retained by a local world in this process.
pub fn client_tectonic_snow_start_offset_of(level: LevelKey) -> Option<i32> {
    if EXTERNAL_CLIENT_SESSION.load(std::sync::atomic::Ordering::Relaxed) {
        None
    } else {
        tectonic_snow_start_offset_of(level)
    }
}

/// Replaces every registered sea level, as a world opens.
pub fn set_sea_levels(levels: Vec<(LevelKey, i32)>) {
    *sea_levels_mut() = levels.into_iter().collect();
}

/// Registers one level's sea level: its generator's, or the one a server sent
/// (`CommonPlayerSpawnInfo.seaLevel`).
pub fn register_sea_level(level: LevelKey, sea_level: i32) {
    sea_levels_mut().insert(level, sea_level);
}

/// Removes one level's registered sea level, as a runtime level is unpublished: a later
/// open of the same id must not inherit the previous generator's sea level.
pub fn remove_sea_level(level: LevelKey) {
    sea_levels_mut().remove(&level);
}

/// The sea level a mod's level was registered with, if it has one.
pub fn registered_sea_level(level: LevelKey) -> Option<i32> {
    SEA_LEVELS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&level)
        .copied()
}

/// A level's sea level: the one its noise settings give (`registered_sea_level`), else the
/// built-in level's (`vanilla_sea_level`).
pub fn sea_level_of(level: LevelKey) -> i32 {
    registered_sea_level(level).unwrap_or_else(|| vanilla_sea_level(level))
}

/// Game rules consulted by block behaviour (vanilla defaults).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameRules {
    pub water_source_conversion: bool,
    pub lava_source_conversion: bool,
    pub random_tick_speed: i32,
    pub block_drops: bool,
    pub mob_griefing: bool,
    pub max_snow_accumulation_height: i32,
    pub spawn_mobs: bool,
    pub spawn_monsters: bool,
    /// `fire_spread_radius_around_player`: -1 spreads everywhere.
    pub fire_spread_radius_around_player: i32,
    pub spread_vines: bool,
    /// `tnt_explodes`: off, `TntBlock.prime` lights no fuse.
    pub tnt_explodes: bool,
}
impl Default for GameRules {
    fn default() -> Self {
        Self {
            water_source_conversion: true,
            lava_source_conversion: false,
            random_tick_speed: 3,
            block_drops: true,
            mob_griefing: true,
            max_snow_accumulation_height: 1,
            spawn_mobs: true,
            spawn_monsters: true,
            fire_spread_radius_around_player: 128,
            spread_vines: true,
            tnt_explodes: true,
        }
    }
}

/// Entity filters for the entity-sensing blocks (pressure plates, tripwire).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityQuery {
    /// Any entity that does not ignore block triggers (wooden plates, tripwire).
    Everything,
    /// Living entities only (stone plates).
    Mobs,
    /// Minecarts only (detector rails).
    Minecart,
    /// Arrows only (`AbstractArrow`, thrown tridents included): the entities
    /// a wooden button senses.
    Arrows,
}

/// The UUID of a player excluded from a level event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelEventPlayer(pub u128);

/// Side effects reported to the caller, in vanilla call order.
#[derive(Clone, Debug, PartialEq)]
pub enum LevelEvent {
    /// `Level.levelEvent(type, pos, data)`, using vanilla's numeric event IDs
    /// (e.g. 2001 block destroyed with `data` = state ID, 1501 lava
    /// extinguished, 1009 fire extinguished, 1502 redstone torch burnout,
    /// 2009 dripping water/sponge, 1033/1034 ... per `LevelEvent.java`).
    LevelEvent {
        id: i32,
        pos: BlockPos,
        data: i32,
        source: Option<LevelEventPlayer>,
    },
    /// `Level.playSound(null, pos, sound, BLOCKS, volume, pitch)`.
    Sound {
        pos: BlockPos,
        sound: Arc<str>,
        volume: f32,
        pitch: f32,
    },
    /// A placed template's container whose data has a `LootTable`
    /// (`RandomizableContainer.tryLoadLootTable`): the caller keeps the table
    /// and rolls it, as for a container a command gives one.
    ContainerLootTable {
        pos: BlockPos,
        tag: horizon_core::nbt::Tag,
    },
    /// A placed template's sign with `allow_op_features`: the caller resolves
    /// its text (`SignBlockEntity.resolveLines`).
    OperatorSignText { pos: BlockPos },
    /// `Block.dropResources(state, level, pos)`: the caller evaluates the
    /// block's loot table (no tool, no breaker) and pops the items.
    DropResources { pos: BlockPos, state: BlockStateId },
    /// `FallingBlockEntity.fall`: the block at `pos` was already replaced by its
    /// fluid's legacy block; the caller spawns and simulates a falling-block
    /// entity carrying `state` and calls [`Behaviours::falling_block_landed`]
    /// (or drops the item) when it lands.
    FallingBlock {
        pos: BlockPos,
        state: BlockStateId,
        /// Tip damage configured by `SpeleothemBlock.spawnFallingStalactite`.
        hurt_per_distance: Option<f32>,
    },
    /// A sapling reached stage 1 and tried to grow (`TreeGrower.growTree`).
    /// The caller runs the grower's configured feature and, on success,
    /// replaces the sapling (vanilla leaves the sapling on failure).
    GrowTree {
        pos: BlockPos,
        state: BlockStateId,
        grower: Arc<str>,
    },
    /// A configured feature placement request from a bonemealed or random-ticked
    /// block (huge mushrooms, fungi). The block was already removed when vanilla
    /// does so before placing; on failure the caller restores `state`.
    PlaceFeature {
        pos: BlockPos,
        state: BlockStateId,
        feature: Arc<str>,
    },
    /// `TntBlock.prime`: spawn primed TNT at `pos`, pushed along `rot`
    /// (radians, drawn from the level random by `new PrimedTnt` as the prime
    /// happens, after the rule check). The primed sound and
    /// game event follow as their own events. Only a prime that succeeded is
    /// announced; each caller removes the block as vanilla's does.
    PrimeTnt { pos: BlockPos, rot: f64 },
    /// Block-entity or entity side effects the caller implements: `"dispense"`
    /// (dispenser/dropper/crafter scheduled tick), `"brushable"` (a suspicious
    /// block's scheduled tick: `checkReset`), `"hatch"` (frogspawn
    /// hatched into tadpoles; the block is already destroyed), `"portal_spawn"`
    /// (a nether portal won its zombified piglin roll; the caller checks
    /// `anyPlayerCloseEnoughForSpawning` and spawns below the portal),
    /// `"golem"` (a carved pumpkin or `#horizon:golem_heads` block was placed;
    /// the caller builds the golem its blocks complete), `"wither"` (a wither
    /// skeleton skull was placed by a placement; the caller checks the
    /// wither pattern).
    BlockEvent {
        pos: BlockPos,
        state: BlockStateId,
        kind: &'static str,
    },
    /// A queued block event that reached a block entity
    /// (`BaseEntityBlock.triggerEvent`): the client's copy runs
    /// `BlockEntity.triggerEvent(a, b)` (`ClientboundBlockEventPacket`), as
    /// for a bell's ring (event 1, the struck direction).
    BlockEntityEvent {
        pos: BlockPos,
        state: BlockStateId,
        a: i32,
        b: i32,
        /// A part that handled the event already replaced the local behavior.
        run_local: bool,
    },
    /// A player-side effect of [`Behaviours::use_without_item`].
    Player {
        pos: BlockPos,
        state: BlockStateId,
        effect: PlayerEffect,
    },
    /// `Level.gameEvent` (vibration system), by vanilla identifier, with the
    /// affected block state when the event carries one.
    GameEvent {
        pos: BlockPos,
        event: &'static str,
        state: Option<BlockStateId>,
        /// Vanilla posts it with no source entity even while a player acts: a
        /// neighbour or shape update (`NoteBlock.neighborChanged`'s
        /// `playNote(null, …)`, `DoorBlock.neighborChanged`'s
        /// `gameEvent(null, …)`), `onPlace`, `Level.destroyBlock` without an
        /// entity, `TntBlock.prime` without one. The caller then names no
        /// actor, so a shrieker or warden blames nobody. False: the method
        /// that acts for the entity posts it (`LeverBlock.pull`'s
        /// `gameEvent(player, …)`), and the caller names its actor.
        sourceless: bool,
    },
    /// `Level.sendParticles` of one `TrailParticleOption` from the block's
    /// centre (`Vec3.atCenterOf(pos)`) towards `target`, drawn for `duration`
    /// ticks in `color` (RGB).
    TrailParticle {
        pos: BlockPos,
        target: [f64; 3],
        color: u32,
        duration: i32,
    },
}

/// What spreads from one block to another (`LevelAccess::allow_spread`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spread {
    /// A fluid flows into the block (`FlowingFluid.spreadTo`).
    Fluid,
    /// Fire spreads to the block or burns it (`FireBlock.tick`,
    /// `checkBurnOut`).
    Fire,
}

mod block_entity_neighbors;
pub use block_entity_neighbors::BlockEntityNeighbors;

/// The world as seen by block behaviour. Implemented by the game and tests.
pub trait LevelAccess: BlockEntityNeighbors {
    /// `Player.canEat(false)` at the cake bite, after item-specific interactions
    /// have passed. Defaults to the interacting player's vanilla hunger answer.
    fn cake_can_eat(&self, vanilla: bool) -> bool {
        vanilla
    }
    /// `WorldBorder.isWithinBounds(BlockPos)` for block movement.
    fn within_world_border(&self, _pos: BlockPos) -> bool {
        true
    }
    /// Whether a hopper may pick up this dropped item stack. The default allows.
    fn allow_hopper_pickup_item(&self, _pos: BlockPos, _item: &str, _count: u32) -> bool {
        true
    }
    /// Whether `kind` may spread from `from` to `to`: a native mod may refuse
    /// (land claims), and the block at `to` stays as it is. Fire asks after
    /// its random draws, which a refusal doesn't change. The default allows.
    fn allow_spread(&self, _kind: Spread, _from: BlockPos, _to: BlockPos) -> bool {
        true
    }
    /// Returns the state to place for a liquid conversion, or None to cancel.
    fn fluid_place_block(
        &self,
        _pos: BlockPos,
        _liquid_pos: BlockPos,
        state: BlockStateId,
    ) -> Option<BlockStateId> {
        Some(state)
    }
    /// Whether the fluid at `pos` may run its scheduled tick (`FlowingFluid.tick`): a native mod
    /// that simulates a fluid itself refuses, and the tick changes nothing and schedules nothing.
    /// The default allows.
    fn allow_fluid_tick(&self, _pos: BlockPos, _fluid: &'static str) -> bool {
        true
    }
    /// Which neighbouring face is down for this scheduled fluid tick and its spread.
    fn fluid_gravity(&self, _pos: BlockPos, _fluid: &'static str) -> Direction {
        Direction::Down
    }
    fn allow_fluid_level_change(
        &self,
        _pos: BlockPos,
        _fluid: &'static str,
        _from: i32,
        _to: i32,
    ) -> bool {
        true
    }
    /// Whether the fluid source at `pos` (`state`) counts towards making a new
    /// source beside it (NeoForge's `CreateFluidSourceEvent`). `vanilla` is
    /// the fluid's own rule (`water_source_conversion`, `lava_source_conversion`).
    fn create_fluid_source(&self, _pos: BlockPos, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// What a mod's fluid does at `pos`, given what it registered (its `FluidPart`s).
    fn mod_fluid_rules(
        &self,
        _pos: BlockPos,
        _fluid: crate::fluid::ModFluid,
        registered: crate::fluid::ModFluidRules,
    ) -> crate::fluid::ModFluidRules {
        registered
    }
    fn allow_block_ignite(&self, _pos: BlockPos, _cause: &'static str) -> bool {
        true
    }
    fn allow_block_burn(&self, _pos: BlockPos) -> bool {
        true
    }
    /// Whether the big dripleaf `state` at `pos` may take `tilt` (`unstable` under an entity
    /// standing on it, `full` from a projectile) because of the entity with id `entity`.
    fn allow_big_dripleaf_tilt(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _tilt: &'static str,
        _entity: u32,
    ) -> bool {
        true
    }
    /// Select or cancel the feature a block is about to grow into; `None` when
    /// vanilla has none to place.
    fn block_grow_feature<'a>(
        &mut self,
        _pos: BlockPos,
        feature: Option<&'a str>,
    ) -> Option<std::borrow::Cow<'a, str>> {
        feature.map(std::borrow::Cow::Borrowed)
    }
    /// Whether a crop-like block grows on this random tick (NeoForge's
    /// `CommonHooks.canCropGrow`). `vanilla` is the game's own answer, its
    /// random roll already drawn.
    fn crop_grow_pre(&mut self, _pos: BlockPos, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// A crop-like block grew (NeoForge's `CommonHooks.fireCropGrowPost`).
    fn crop_grow_post(&mut self, _pos: BlockPos, _original: BlockStateId) {}
    fn allow_leaves_decay(&self, _pos: BlockPos) -> bool {
        true
    }
    /// Session-only watered areas, checked before vanilla's farmland water scan.
    fn has_water_ticket(&self, _pos: BlockPos) -> bool {
        false
    }
    fn allow_moisture_change(&self, _pos: BlockPos, _from: i32, _to: i32) -> bool {
        true
    }
    fn observe_sponge_absorb(&self, _pos: BlockPos) {}
    /// A feature grew from `source` (a sapling or a fungus) and changed `placed`, in order. The
    /// blocks are already in the world; nothing is answered. Asked only when the feature placed.
    fn structure_grow(&self, _source: BlockPos, _placed: &[[i32; 3]]) {}
    fn allow_block_fade(&self, _pos: BlockPos, _from: BlockStateId, _to: BlockStateId) -> bool {
        true
    }
    fn allow_block_form(&self, _pos: BlockPos, _from: BlockStateId, _to: BlockStateId) -> bool {
        true
    }
    /// Returns the new note, or None to cancel tuning. `instrument` is the
    /// block's index in `data::INSTRUMENTS`.
    fn note_block_change(
        &self,
        _pos: BlockPos,
        _instrument: u8,
        _old: i32,
        new: i32,
    ) -> Option<i32> {
        Some(new)
    }
    /// `NoteBlock.playNote`: the note block at `pos` is about to play
    /// `instrument` (an index into `data::INSTRUMENTS`) at `note` (0 to 24).
    /// `by_player` is false for redstone, whose `playNote` has no player.
    /// The level may change either; false stops the note.
    fn note_block_play(
        &self,
        _pos: BlockPos,
        _by_player: bool,
        _instrument: &mut u8,
        _note: &mut i32,
    ) -> bool {
        true
    }
    /// `BaseFireBlock.onPlace` found the empty frame `shape` around the fire
    /// `state` at `pos`: whether the portal may fill it.
    fn allow_portal_spawn(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _shape: &PortalShape,
    ) -> bool {
        true
    }
    fn allow_bell_ring(&self, _pos: BlockPos) -> bool {
        true
    }
    /// The sound type `state`, just placed at `pos`, plays its place sound from
    /// (`IBlockExtension.getSoundType`): `sounds`, its own, unless a mod's block part answers
    /// another (`BlockItem.place`, asked with the placing player, or none when nothing places
    /// it, such as a dispenser). The default keeps the block's own.
    fn place_sound_type(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        sounds: Arc<data::Sounds>,
    ) -> Arc<data::Sounds> {
        sounds
    }
    fn allow_cauldron_level_change(
        &self,
        _pos: BlockPos,
        _from: i32,
        _to: i32,
        _reason: &'static str,
    ) -> bool {
        true
    }
    /// Whether the piston at `piston` may push the blocks `push` one step
    /// `direction` and destroy `destroy` (`PistonBaseBlock.moveBlocks`, once
    /// the structure resolved; `extending` is the piston's move type).
    /// Refused, it moves nothing, as a structure that can't move. The default
    /// allows.
    fn allow_piston_move(
        &self,
        _piston: BlockPos,
        _direction: Direction,
        _extending: bool,
        _push: &[BlockPos],
        _destroy: &[BlockPos],
    ) -> bool {
        true
    }
    /// Whether piston moves disable vanilla rail duplication (`server.toml` `[exploits]
    /// disable_rail_duplication`). Defaults to `false` for 1:1 vanilla 26.3 parity.
    fn disable_rail_duplication(&self) -> bool {
        false
    }
    /// Whether piston moves disable vanilla carpet duplication (`server.toml` `[exploits]
    /// disable_carpet_duplication`). Defaults to `false` for 1:1 vanilla 26.3 parity.
    fn disable_carpet_duplication(&self) -> bool {
        false
    }
    /// Whether piston moves disable vanilla TNT entity duplication (`server.toml` `[exploits]
    /// disable_tnt_duplication`). Defaults to `false` for 1:1 vanilla 26.3 parity.
    fn disable_tnt_duplication(&self) -> bool {
        false
    }
    /// Observe the piston at `piston` having pushed the blocks `push` one step
    /// `direction` and destroyed `destroy`, at the end of
    /// `PistonBaseBlock.moveBlocks`, after the neighbour updates. The default
    /// does nothing.
    fn observe_piston_moved(
        &self,
        _piston: BlockPos,
        _direction: Direction,
        _extending: bool,
        _push: &[BlockPos],
        _destroy: &[BlockPos],
    ) {
    }
    /// NeoForge's `IBlockExtension.onDestroyedByPushReaction`: the piston move
    /// `piston_move_blocks` resolved destroys the block `state` at `pos`, the
    /// blocks moving `direction`, after it dropped its resources and before
    /// its cell becomes air; `fluid` is the fluid state the cell holds. `ticks`
    /// schedules the ticks the level's writes schedule; a write to a cell of
    /// the move is overwritten, as the pushed states were read before. The
    /// default does nothing.
    fn on_destroyed_by_push_reaction(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        _fluid: FluidState,
    ) {
    }
    /// Observe a committed `Level.setBlock` state change, before its side effects.
    fn observe_block_changed(&self, _pos: BlockPos, _old: BlockStateId, _new: BlockStateId) {}
    /// NeoForge's `IBlockExtension.onBlockStateChange`: a `Level.setBlock` that held changed
    /// the block at `pos` from `old` to `new`, observed at the end of the write
    /// (`updatePOIOnBlockStateChange`), after the client update, the neighbour updates and the
    /// neighbours' shape updates. A write whose `on_place` replaced the block is not observed.
    fn observe_block_state_change(&self, _pos: BlockPos, _old: BlockStateId, _new: BlockStateId) {}
    /// Whether `observe_block_state_change` would hear a change from `old` to `new`; a write
    /// inside a running neighbour update queues its notice only when this is true. The
    /// default hears nothing.
    fn observes_block_state_change(&self, _old: BlockStateId, _new: BlockStateId) -> bool {
        false
    }
    /// NeoForge's `NeighborNotifyEvent`: the block at `pos` is about to tell
    /// its neighbours it changed (`ServerLevel.updateNeighborsAt`, or
    /// `updateNeighborsAtExceptFromFacing` with the side it skips). True
    /// cancels it: no neighbour hears. Must not alter the update queue.
    fn neighbor_notify(&self, _pos: BlockPos, _skipped: Option<Direction>) -> bool {
        false
    }
    /// Observe `BlockState.handleNeighborChanged` before the block handles it,
    /// with the level's `ticks`, as vanilla's `neighborChanged` gets the mutable
    /// level itself (a part may read signals, schedule ticks, or write blocks
    /// immediately). Any follow-up neighbour updates from `Behaviours::set_block`
    /// queue onto the active `NeighborUpdater` and stay bounded by `updater.max`.
    /// Returns `true` when a listener ran so the caller can re-check whether the
    /// block at `pos` changed before running vanilla handling on `state`. The
    /// default does nothing and returns `false`.
    fn observe_neighbor_changed(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _changed: BlockId,
        _moved: bool,
    ) -> bool {
        false
    }
    /// Whether the block `state` must not run its template's own behaviour now: a mod block
    /// whose mod is installed and switched off. Its hooks are off, and the template's ticks,
    /// shape updates, neighbour reactions, block events and entity contacts would rewrite or
    /// remove it, so it keeps still until the mod is on again. Only the authoritative level
    /// answers true: a client replays what its server decided. Asked on hot paths: a vanilla
    /// block must answer at once. The default is false.
    fn template_suppressed(&self, _state: BlockStateId) -> bool {
        false
    }
    /// `BlockState.randomTick` from `ServerLevel.tickChunk`, before the block
    /// handles it. The level may change the block (`Behaviours::set_block`
    /// with `ticks`); setting `handled` skips the block's own random tick. A
    /// level that changed the block without setting `handled` must put the
    /// block's state as it is now in `state`: the block's own random tick
    /// runs on it. The default does nothing.
    fn before_random_tick(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: &mut BlockStateId,
        _handled: &mut bool,
    ) {
    }
    /// `BlockBehaviour.onPlace` from `LevelChunk.setBlockState` on a server, before the placed
    /// block's own `onPlace` runs. The level may change blocks (`Behaviours::set_block` with
    /// `ticks`); setting `handled` skips the block's own `onPlace`. A level that changed the block
    /// without setting `handled` must put the block's state as it is now in `state`: the block's
    /// own `onPlace` then runs only if it is still the placed block. The default does nothing.
    fn before_on_place(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: &mut BlockStateId,
        _old: BlockStateId,
        _moved: bool,
        _handled: &mut bool,
    ) {
    }
    /// `BlockState.tick` from `ServerLevel.tickBlock` (a due scheduled tick
    /// whose block is still there), before the block handles it. The level
    /// may change the block (`Behaviours::set_block` with `ticks`); setting
    /// `handled` skips the block's own tick. A level that changed the block
    /// without setting `handled` must put the block's state as it is now in
    /// `state`: the block's own tick runs on it. The default does nothing.
    fn before_tick_block(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: &mut BlockStateId,
        _handled: &mut bool,
    ) {
    }
    /// `BonemealableBlock.isValidBonemealTarget` for the block `state` at
    /// `pos`, a block the port knows no `BonemealableBlock` for: a native mod
    /// answers it for its own blocks, and bone meal is then used up on one as
    /// vanilla uses it up (the caller fires the growth particles and consumes
    /// the meal). Asked on both sides, as vanilla asks it on both (a client
    /// predicts the use with it), so a mod that can only grow on a server says
    /// so with `is_client_side`. `Some(false)` refuses it, even a block whose
    /// template takes bone meal; `None` (the default) leaves the block its own
    /// `BonemealableBlock`, or none.
    fn is_valid_bonemeal_target(&self, _pos: BlockPos, _state: BlockStateId) -> Option<bool> {
        None
    }
    /// `BonemealableBlock.isBonemealSuccess` for the block `state` at `pos`,
    /// after `is_valid_bonemeal_target` said yes: whether it grows this time.
    /// Vanilla draws the level's random here, so a mod's draws through
    /// [`LevelAccess::random`] stay in vanilla's order. The default says no.
    fn is_bonemeal_success(&mut self, _pos: BlockPos, _state: BlockStateId) -> bool {
        false
    }
    /// `BonemealableBlock.performBonemeal` for the block `state` at `pos`:
    /// the growth itself, after `is_bonemeal_success` said yes. The meal is
    /// used up either way, as vanilla uses it up. `ticks` schedules the ticks
    /// the growth schedules, as `before_update_shape` hands them. The default
    /// does nothing.
    fn perform_bonemeal(&mut self, _ticks: &mut Ticks, _pos: BlockPos, _state: BlockStateId) {}
    /// `Block.affectNeighborsAfterRemoval` of a mod's part for the block `state` that stood
    /// at `pos` (`moved`: pushed by a piston), after the block's own class ran: the updates it
    /// asks for go in `updates` in order, and the level runs them. It is inside the level's
    /// write, so it cannot write. The default asks for nothing.
    fn affect_neighbors_after_removal(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _moved: bool,
        _updates: &mut Vec<NeighbourUpdate>,
    ) {
    }
    /// `BlockState.updateShape` for `state` at `pos` after its neighbour in
    /// `direction` became `neighbour`, before the block computes it. `state`
    /// may not be in the level yet (a piston landing it). A state put in
    /// `new` is the result, and the block's own `updateShape` doesn't run;
    /// the level may schedule ticks through `ticks`, as that would. The
    /// default does nothing.
    #[allow(clippy::too_many_arguments)]
    fn before_update_shape(
        &self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        _neighbour_pos: BlockPos,
        _neighbour: BlockStateId,
        _new: &mut Option<BlockStateId>,
    ) {
    }
    /// An item's placement source override, before `BlockPlaceContext` resolves
    /// the target. `None` retains the source of the original click.
    fn placement_source(&self, _context: &PlacementContext) -> Option<PlacementSource> {
        None
    }
    /// `BlockState.canBeReplaced(BlockPlaceContext)` for `state`, which stands
    /// at `pos`, before the block answers it: a native mod decides for its own
    /// blocks whether what is being placed may take their position. An answer
    /// put in `replaceable` stands. The default does nothing.
    fn before_can_be_replaced(
        &self,
        _ticks: &Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _context: &PlacementContext,
        _replaceable: &mut Option<bool>,
    ) {
    }
    /// `Block.getStateForPlacement(BlockPlaceContext)` for the block whose
    /// default state is `state`, before the block computes the state it is
    /// placed in: a native mod chooses it for its own blocks (a block that
    /// faces the player, sits on the clicked face, or comes waterlogged).
    /// `context` is vanilla's `BlockPlaceContext`, `fluid` the fluid in the
    /// position the block would go in. `answer` starts empty: `Some(Some(s))`
    /// places `s`, a state of the block's own, `Some(None)` refuses the
    /// placement (vanilla's `null` return: the block goes nowhere and nothing
    /// is consumed), and `None` leaves the block's own `getStateForPlacement`
    /// to run. The default does nothing.
    #[allow(clippy::option_option)]
    fn before_state_for_placement(
        &self,
        _ticks: &Ticks,
        _state: BlockStateId,
        _context: &PlacementContext,
        _fluid: FluidState,
        _answer: &mut Option<Option<BlockStateId>>,
    ) {
    }
    /// `BlockState.canSurvive(level, pos)` for `state` at `pos`, before the
    /// block answers it: placing it (`BlockItem.canPlace`), a plant's or an
    /// attached block's shape update, and every other rule that asks. `state`
    /// may not be in the level yet (it is being placed). An answer put in
    /// `survives` is the result, and the block's own rule doesn't run. The
    /// default does nothing.
    fn before_can_survive(
        &self,
        _ticks: &Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _survives: &mut Option<bool>,
    ) {
    }
    /// `IBlockExtension.canSustainPlant` for the soil `ground` at `ground_pos`
    /// and the plant `state` above it, before the plant answers `mayPlaceOn`.
    /// An answer put in `sustains` is the result. The default does nothing.
    fn before_can_sustain_plant(
        &self,
        _state: BlockStateId,
        _ground: BlockStateId,
        _ground_pos: BlockPos,
        _sustains: &mut Option<bool>,
    ) {
    }
    /// Whether a part may answer `IBlockExtension.isFertile`: asked once per
    /// `CropBlock.getGrowthSpeed`, so with none the speed is vanilla's loop.
    /// The default is false.
    fn asks_is_fertile(&self) -> bool {
        false
    }
    /// `IBlockExtension.isFertile` for the soil `state` at `pos`, a block in
    /// `#grows_crops` under a crop: `fertile` starts at vanilla's answer
    /// (`moisture > 0`). The default does nothing.
    fn before_is_fertile(&self, _state: BlockStateId, _pos: BlockPos, _fertile: &mut bool) {}
    /// Whether a part may answer `IBlockExtension.canBeHydrated` for the
    /// farmland `state`: asked once before its scan, so with none the scan is
    /// vanilla's. The default is false.
    fn asks_can_be_hydrated(&self, _state: BlockStateId) -> bool {
        false
    }
    /// `IBlockExtension.canBeHydrated` for the farmland `state` at `pos` and
    /// the non-empty `fluid` at `fluid_pos`: an answer put in `hydrates`
    /// decides, left `None` the `#water` rule does. The default does nothing.
    fn before_can_be_hydrated(
        &self,
        _state: BlockStateId,
        _pos: BlockPos,
        _fluid: FluidState,
        _fluid_pos: BlockPos,
        _hydrates: &mut Option<bool>,
    ) {
    }
    /// `VegetationBlock.mayPlaceOn(ground, level, groundPos)` for the plant
    /// `state`, before the plant answers it: the blocks a plant can stand on,
    /// which its `canSurvive` asks. An answer put in `may` is the result. The
    /// default does nothing.
    fn before_may_place_on(
        &self,
        _state: BlockStateId,
        _ground: BlockStateId,
        _ground_pos: BlockPos,
        _may: &mut Option<bool>,
    ) {
    }
    /// `Level.isClientSide`: this level is a client's copy (false on a
    /// server, a host or the test harness).
    fn is_client_side(&self) -> bool {
        false
    }
    /// `FireBlock`'s flammability table for `state` at `pos`, asked from its
    /// side `face` (the one facing the fire, or the air fire may take), before
    /// the table answers it: `(igniteOdds, burnOdds)`, as
    /// `FireBlock.setFlammable` sets them. Fire spread, burning out and where
    /// fire can stand read it; a waterlogged state never burns and isn't
    /// asked. An answer put in `odds` is the result, clamped to 0 to 100. The
    /// default does nothing.
    fn before_fire_odds(
        &self,
        _state: BlockStateId,
        _pos: BlockPos,
        _face: Direction,
        _odds: &mut Option<(i32, i32)>,
    ) {
    }
    /// Whether the block `state` at `pos`, under a fire, keeps it burning
    /// (`FireBlock.tick`'s `DimensionType.infiniburn` check), before the
    /// dimension's tag answers it. An answer put in `source` is the result.
    /// The default does nothing.
    fn before_is_fire_source(
        &self,
        _state: BlockStateId,
        _pos: BlockPos,
        _source: &mut Option<bool>,
    ) {
    }
    /// `LavaFluid.isFlammable` for the block `state` at `pos`, asked from its
    /// side `face` (the one facing the air the fire would take), before the
    /// state's `IGNITED_BY_LAVA` flag answers it. An answer put in `ignites`
    /// is the result. The default does nothing.
    fn before_ignited_by_lava(
        &self,
        _state: BlockStateId,
        _pos: BlockPos,
        _face: Direction,
        _ignites: &mut Option<bool>,
    ) {
    }
    /// Fire burned the block `state` at `pos` from its side `face`, the one
    /// facing the fire (`FireBlock.checkBurnOut`), after the cell became fire
    /// or air and after a TNT-class block primed. `ticks` schedules the ticks
    /// the level's writes schedule. The default does nothing.
    fn on_caught_fire(
        &mut self,
        _ticks: &mut Ticks,
        _state: BlockStateId,
        _pos: BlockPos,
        _face: Direction,
    ) {
    }
    /// `CampfireBlock.isSmokeSource(state)` for the block under a campfire,
    /// before vanilla's rule (a hay bale) answers it: true makes the campfire
    /// a signal fire. An answer put in `smoke` is the result. The default
    /// does nothing.
    fn before_smoke_source(&self, _state: BlockStateId, _smoke: &mut Option<bool>) {}
    /// `getBlockState`. Unloaded or out-of-bounds positions read as air.
    fn block_state(&self, pos: BlockPos) -> BlockStateId;
    /// The six cardinal neighbour block states of `pos` in [`Direction::ALL`] order.
    fn cardinal_blocks(&self, pos: BlockPos) -> [BlockStateId; 6] {
        Direction::ALL.map(|d| self.block_state(update::rel(pos, d)))
    }
    /// Storage write (`LevelChunkSection.setBlockState`). Returns the previous
    /// state, or None when nothing could be stored (unloaded chunk).
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId>;
    /// Notify clients of a completed block write, when `UPDATE_CLIENTS` is set.
    fn send_block_updated(&mut self, _pos: BlockPos) {}
    fn is_loaded(&self, pos: BlockPos) -> bool;
    /// Inclusive minimum and exclusive maximum build height.
    fn min_y(&self) -> i32 {
        -64
    }
    fn max_y(&self) -> i32 {
        320
    }
    /// `getHeight(WORLD_SURFACE, x, z)`: one above the column's highest
    /// block that isn't air. Only air lies above it, so scans for the other
    /// heightmaps start there. The default, `max_y`, scans the whole column.
    fn world_surface(&self, _x: i32, _z: i32) -> i32 {
        self.max_y()
    }
    /// Whether the world's enabled features contain `minecraft:redstone_experiments`.
    fn redstone_experiments(&self) -> bool {
        false
    }
    /// Vanilla `level.random` (a `LegacyRandomSource`).
    fn random(&mut self) -> &mut LegacyRandom;
    fn game_time(&self) -> i64;
    fn block_light(&self, _pos: BlockPos) -> i32 {
        0
    }
    fn sky_light(&self, _pos: BlockPos) -> i32 {
        15
    }
    /// `Level.getSkyDarken` (0 at noon, up to 11 at night).
    fn sky_darken(&self) -> i32 {
        0
    }
    /// `EnvironmentAttributes.SUN_ANGLE` at `pos`, in degrees (0 at noon).
    fn sun_angle(&self, _pos: BlockPos) -> f32 {
        0.0
    }
    fn is_raining(&self) -> bool {
        false
    }
    fn is_thundering(&self) -> bool {
        false
    }
    fn is_raining_at(&self, _pos: BlockPos) -> bool {
        false
    }
    fn dimension(&self) -> Dimension {
        Dimension::Overworld
    }
    /// The level's key.
    fn level_key(&self) -> LevelKey {
        self.dimension().key()
    }
    /// The level's sea level (`Level.getSeaLevel`): a mod level's own, from its noise settings,
    /// else the built-in level's.
    fn sea_level(&self) -> i32 {
        sea_level_of(self.level_key())
    }
    /// The loaded level's converted Tectonic snow-start offset, if present.
    fn tectonic_snow_start_offset(&self) -> Option<i32> {
        tectonic_snow_start_offset_of(self.level_key())
    }
    /// `DimensionType.infiniburn` resolved once for this level; None lets the fire tick resolve the tag from the bundle.
    fn infiniburn(&self) -> Option<&data::BlockSet> {
        None
    }
    /// `#horizon:golem_heads` resolved once for this level; `None` leaves vanilla carved pumpkins as the only heads.
    fn golem_heads(&self) -> Option<&data::BlockSet> {
        None
    }
    /// Membership in this world's loaded tags. An absent tag in a loaded
    /// registry answers false. None uses the bundled block or fluid tags.
    fn block_tag_contains(&self, _tag: &str, _block: &str) -> Option<bool> {
        None
    }
    fn fluid_tag_contains(&self, _tag: &str, _fluid: &str) -> Option<bool> {
        None
    }
    /// The level's dimension type.
    fn dimension_type(&self) -> &DimensionFacts {
        DimensionFacts::of_level(self.level_key())
    }
    fn game_rules(&self) -> GameRules {
        GameRules::default()
    }
    /// `Difficulty.getId()` (peaceful 0 .. hard 3).
    fn difficulty(&self) -> i32 {
        2
    }
    /// `ServerLevel.canSpreadFireAround` (fire-spread radius around players).
    fn can_spread_fire_around(&self, _pos: BlockPos) -> bool {
        true
    }
    /// The `INCREASED_FIRE_BURNOUT` environment attribute at `pos` (a biome
    /// attribute).
    fn increased_fire_burnout(&self, _pos: BlockPos) -> bool {
        false
    }
    /// The `CREAKING_ACTIVE` environment attribute at `pos`
    /// (`Level.environmentAttributes().getValue(CREAKING_ACTIVE, pos)`), sampled
    /// through the dimension, biome and timeline layers. None when the level
    /// samples no environment attributes: the caller then reads the built-in
    /// day timeline's window.
    fn creaking_active(&self, _pos: BlockPos) -> Option<bool> {
        None
    }
    /// `Level.isUnobstructed(state, pos, context)`: whether the state's
    /// collision shape at `pos` would intersect an entity.
    fn is_unobstructed(&self, _pos: BlockPos, _state: BlockStateId) -> bool {
        true
    }
    /// Comparator input from a block entity (`getAnalogOutputSignal` of
    /// containers, jukeboxes, lecterns, ...). State-only sources (cake,
    /// composter, cauldrons, beehives, ...) are evaluated by the library.
    fn block_entity_analog_signal(
        &mut self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
    ) -> i32 {
        0
    }
    /// `ItemFrame.getAnalogOutput` of the one item frame in the block at
    /// `pos` that faces `facing` (`ComparatorBlock.getItemFrame`), or None when
    /// there is not exactly one.
    fn item_frame_analog_output(&self, _pos: BlockPos, _facing: Direction) -> Option<i32> {
        None
    }
    /// `ContainerOpenersCounter.getEntitiesWithContainerOpen` is not empty for
    /// the container at `pos`: someone has it open (a double chest's menu
    /// counts for both halves; a copper golem's open chest too).
    fn container_open(&self, _pos: BlockPos) -> bool {
        false
    }
    /// `Level.getBlockEntity(pos) instanceof Container`
    /// (`JukeboxBlockEntity.isInPlaylistMode`): whether a container block
    /// entity lives at `pos`. The default has none.
    fn block_entity_is_container(&self, _pos: BlockPos) -> bool {
        false
    }
    /// `ContainerOpenersCounter.recheckOpenCount` for the chest or ender chest
    /// block entity at `pos`: recounts its openers and returns the previous
    /// and new counts (the caller plays open/close effects when they change),
    /// or None when there is no such block entity.
    fn recheck_container_openers(&mut self, _pos: BlockPos) -> Option<(i32, i32)> {
        None
    }
    /// `CommandBlockEntity.setPowered` for the command block entity at `pos`:
    /// stores `powered` and returns the previous flag and `isAutomatic`, or
    /// None when there is no command block entity.
    fn set_command_block_powered(
        &mut self,
        _pos: BlockPos,
        _powered: bool,
    ) -> Option<(bool, bool)> {
        None
    }
    /// `PotentSulfurBlockEntity.resetCountdown` for the potent sulfur block
    /// entity at `pos` (`PotentSulfurBlock.validBlockState`).
    fn reset_potent_sulfur_countdown(&mut self, _pos: BlockPos) {}
    /// `BlockState.isSignalSource` once the library answered `vanilla`: the
    /// answer to use. The default keeps it.
    fn adjust_signal_source(&self, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// Whether a signal query needs the weak-power block hook.
    fn has_weak_power_hook(&self) -> bool {
        false
    }
    /// Override `SignalGetter.getSignal`'s conductor check for a block.
    fn adjust_should_check_weak_power(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// `PistonStructureResolver`'s slime test (`IBlockExtension.isSlimeBlock`) of `state`
    /// once vanilla answered `vanilla` (a slime block): the answer to use. The default keeps it.
    fn adjust_is_slime_block(&self, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// `PistonStructureResolver.isSticky` (`IBlockExtension.isStickyBlock`) of `state` once
    /// vanilla answered `vanilla` (a slime or honey block): the answer to use. The default
    /// keeps it.
    fn adjust_is_sticky_block(&self, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// `IBlockExtension.canStickTo`: whether `state` sticks to the `other` beside it once the
    /// library answered `vanilla`: the answer to use. The default keeps it.
    fn adjust_can_stick_to(
        &self,
        _state: BlockStateId,
        _other: BlockStateId,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// Whether the rail queries below need the level hooks.
    fn has_rail_hook(&self) -> bool {
        false
    }
    /// `IBaseRailBlockExtension.getRailDirection` of the rail `state` at `pos`, with no cart, once
    /// the library read `vanilla` from its `shape`: the track it lays. The default keeps it.
    fn adjust_rail_direction(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        vanilla: RailShape,
    ) -> RailShape {
        vanilla
    }
    /// `IBaseRailBlockExtension.canMakeSlopes` of the rail `state` at `pos` once the library
    /// answered `vanilla`: whether it may climb toward a raised rail. The default keeps it.
    fn adjust_rail_can_make_slopes(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// `IBaseRailBlockExtension.isFlexibleRail` of the rail `state` at `pos` once the library
    /// answered `vanilla`: whether it may curve. The default keeps it.
    fn adjust_rail_flexible(&self, _pos: BlockPos, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// `IBaseRailBlockExtension.isValidRailShape` of the rail `state` for `shape`, about to be
    /// written, once the library answered `vanilla`. The default keeps it.
    fn adjust_rail_valid_shape(
        &self,
        _state: BlockStateId,
        _shape: RailShape,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// Whether [`Self::adjust_signal_source`] has a listener.
    fn has_signal_source_hook(&self) -> bool {
        false
    }
    /// Whether redstone wire connection queries need the level hook.
    fn has_redstone_wire_connection_hook(&self) -> bool {
        false
    }
    /// `BlockBehaviour.shouldRedstoneWireConnectTo` once the library answered
    /// `vanilla` for the block `state` at `pos`, `direction` pointing from the
    /// wire toward its neighbour (None for a block above or below):
    /// whether redstone wire connects. The default keeps it.
    fn adjust_should_redstone_wire_connect_to(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Option<Direction>,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// Replacement for `Level.removeBlock`; the default keeps the fluid block.
    fn adjust_remove_block(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _moved_by_piston: bool,
        vanilla: BlockStateId,
    ) -> BlockStateId {
        vanilla
    }
    /// Whether connection queries (fences, walls, bars and panes) need the level hooks:
    /// [`Self::adjust_can_be_connected_to`] or [`Self::adjust_connects_to`].
    fn has_connection_hook(&self) -> bool {
        false
    }
    /// NeoForge's `IBlockExtension.canBeConnectedTo`: once the `kind` rule
    /// answered `vanilla` for a fence, wall, or bars or pane beside the block
    /// `state` at `pos`, whether that block lets the `connector` state connect
    /// to it, `direction` pointing from the block toward the connector and
    /// `face_solid` whether the block's face toward it is sturdy. Asked before
    /// [`Self::adjust_connects_to`], which starts from this answer and has the
    /// last word. The default keeps it.
    fn adjust_can_be_connected_to(
        &self,
        _kind: ConnectionKind,
        _pos: BlockPos,
        _state: BlockStateId,
        _connector: BlockStateId,
        _direction: Direction,
        _face_solid: bool,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// The `kind` rule's connection once the library and then the neighbour
    /// ([`Self::adjust_can_be_connected_to`]) answered `vanilla` for the block
    /// `state` at `pos` and the `neighbour` state beside it, `direction`
    /// pointing from the block toward it and `face_solid` its face's
    /// sturdiness: whether the block connects that side. The default keeps it.
    fn adjust_connects_to(
        &self,
        _kind: ConnectionKind,
        _pos: BlockPos,
        _state: BlockStateId,
        _neighbour: BlockStateId,
        _direction: Direction,
        _face_solid: bool,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// `BlockState.hasAnalogOutputSignal` once the library answered `vanilla`:
    /// whether comparators read the block. The default keeps it.
    fn adjust_has_analog_output(&self, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// `BlockState.getAnalogOutputSignal(level, pos, direction)` once the
    /// library answered `vanilla`, `direction` pointing from the block to the
    /// comparator reading it: the output to use. The default keeps it.
    fn adjust_analog_output(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        vanilla: i32,
    ) -> i32 {
        vanilla
    }
    /// `BlockState.getSignal` (or `getDirectSignal` when `direct`) once the
    /// library answered `vanilla`: the signal to use. The default keeps it.
    fn adjust_signal(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        _direct: bool,
        vanilla: i32,
    ) -> i32 {
        vanilla
    }
    /// Weak/strong signal of a block-entity-driven source (trapped chest
    /// openers); other sources are evaluated by the library.
    fn block_entity_signal(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
    ) -> i32 {
        0
    }
    /// Biome answers for a precipitation tick at the column of `pos` (see
    /// [`Precipitation`]); None skips snow/ice formation and cauldron filling.
    fn precipitation(&self, _pos: BlockPos) -> Option<Precipitation> {
        None
    }
    /// Count of entities intersecting `area` that trigger pressure plates or
    /// tripwires under `query`.
    fn count_entities(&self, _area: Aabb, _query: EntityQuery) -> usize {
        0
    }
    /// `ServerLevel.shouldTickBlocksAt`: ticket range, independent of chunk ticking readiness.
    fn should_tick_blocks_at(&self, _chunk: ChunkPos) -> bool {
        true
    }
    /// `ServerLevel.isPositionTickingWithEntitiesLoaded` for scheduled ticks.
    fn is_ticking_chunk(&self, _chunk: ChunkPos) -> bool {
        true
    }
    fn emit(&mut self, _event: LevelEvent) {}
    /// `LevelChunk.setBlockState` replaced a block that had a block entity by
    /// another block: run `BlockEntity.preRemoveSideEffects` when
    /// `side_effects` (containers spill their contents, a jukebox pops its
    /// record, a lectern its book...) and remove the block entity. Called
    /// after the storage write, before `affectNeighborsAfterRemoval`. Returns
    /// how many times the side effects called `updateNeighborsAt(pos, block)`
    /// (a jukebox whose song changed), which the caller then runs.
    fn remove_block_entity(
        &mut self,
        _pos: BlockPos,
        _old: BlockStateId,
        _side_effects: bool,
    ) -> u8 {
        0
    }
    /// Ensure a new block's optional entity after its onPlace completed, as
    /// LevelChunk.setBlockState does. The actual state is supplied; an existing
    /// valid same-block instance must survive. Defaults to no additional factory.
    fn ensure_block_entity(&mut self, _pos: BlockPos, _state: BlockStateId) {}
    /// The block entity of the second half `Block.setPlacedBy` puts beside a placed block (a door's
    /// upper half), which `LevelChunk.setBlockState` makes as for any `EntityBlock`. The placed
    /// position's own is made by the caller of the placement.
    fn ensure_companion_block_entity(&mut self, _pos: BlockPos, _state: BlockStateId) {}
    /// EntityBlock class identity, independent of whether this particular
    /// state's factory creates an instance (e.g. an empty machine cage).
    fn has_native_block_entity(&self, _state: BlockStateId) -> bool {
        false
    }
    /// Whether a block entity a mod made lives at `pos` (`native_block_entity`),
    /// whatever its block's template: it is removed with its block, as for a
    /// template that has one, and a piston moves it only when the block's
    /// part answers `Some(true)` ([`Self::adjust_piston_carries_block_entity`]),
    /// except a push-only block pushed in line, which moves with it unasked
    /// when it can be carried ([`Self::piston_block_entity_carriable`]).
    fn has_mod_block_entity(&self, _pos: BlockPos) -> bool {
        false
    }
    /// The `piston_carries_block_entity` hook (Horizon's own) for the block
    /// `state` at `pos`, asked at the last step of `PistonBaseBlock.isPushable`, only on the
    /// tableswitch's default branch (IMMOVEABLE, POPPED and PUSH return before it; PUSH
    /// in line still meets [`Self::piston_block_entity_carriable`]): `Some(false)`
    /// keeps it in place, `Some(true)`
    /// lets a piston move it with its block entity, and `None` keeps
    /// vanilla's rule (a block with a block entity does not move). The default
    /// answers `None`.
    fn adjust_piston_carries_block_entity(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
    ) -> Option<bool> {
        None
    }
    /// Whether the block entity at `pos` can be taken out and carried by a
    /// moving piston without losing position-owned data: a live owned
    /// payload that is not out for its own tick. This is the guard behind a
    /// `Some(true)` answer above, and it is also applied to a push-only
    /// block pushed in line, which moves without the carries hook being
    /// asked. The default is `true`: levels that hold no block entities, or
    /// hold them live, have nothing the carry would lose.
    fn piston_block_entity_carriable(&self, _pos: BlockPos, _state: BlockStateId) -> bool {
        true
    }
    /// Take the block entity at `from` out of the level with its
    /// attachments, running none of its removal side effects, for the moving
    /// piston `PistonBaseBlock.moveBlocks` puts at `to`, which holds it until
    /// its block lands. Levels without block entities do nothing.
    fn carry_block_entity(&mut self, _from: BlockPos, _to: BlockPos) {}
    /// Install the block entity the moving piston at `pos` carried there, as
    /// a new block entity of that position. False when it carried none.
    fn land_block_entity(&mut self, _pos: BlockPos) -> bool {
        false
    }
    /// Drop the block entity the moving piston at `pos` carried, without
    /// installing it: a client's copy, once the server's block replaced it.
    fn discard_carried_block_entity(&mut self, _pos: BlockPos) {}
    /// `ShulkerBoxBlockEntity.isClosed` at `pos`: whether the box's lid is
    /// still shut. None when no shulker box block entity lives there, or the
    /// level keeps none: vanilla then reads the box as closed, a full cube.
    fn shulker_is_closed(&self, _pos: BlockPos) -> Option<bool> {
        None
    }
    /// The current lid progress used by the box's collision shape.
    fn shulker_lid_progress(&self, _pos: BlockPos) -> Option<f32> {
        None
    }
    /// Load saved block-entity data into the block entity of the block just
    /// placed at `pos` (`BlockEntity.loadWithComponents`): a bee nest a grown
    /// tree placed gets its bees. Levels without block entities drop it.
    fn load_block_entity(&mut self, _pos: BlockPos, _nbt: horizon_core::nbt::Compound) {}
    /// Residency and level policy, before committing any of a mod feature's edits.
    fn can_write_mod_feature(&self, pos: BlockPos) -> bool {
        self.is_loaded(pos)
    }
    /// A validated feature payload for the state at this edit, even if a later edit
    /// replaces it. Notify viewers even for an entity-only update.
    fn load_feature_block_entity(
        &mut self,
        pos: BlockPos,
        _state: BlockStateId,
        nbt: horizon_core::nbt::Compound,
    ) {
        self.load_block_entity(pos, nbt);
        self.send_block_updated(pos);
    }
    fn create_feature_spawner(&mut self, _pos: BlockPos, _nbt: horizon_core::nbt::Compound) {}
    /// Biome identifier at `pos` (`minecraft:plains`), for features placed by
    /// block behaviour (bone meal flowers). None when unknown.
    fn biome_name(&self, _pos: BlockPos) -> Option<&str> {
        None
    }
    /// The climate of the biome at `pos` from the level's own biomes. A client on a server has
    /// no worldgen features to look it up in and answers rain and snow from this.
    fn biome_temperature(
        &self,
        _pos: BlockPos,
    ) -> Option<crate::worldgen::biome_temperature::BiomeTemperatureSettings> {
        None
    }
    /// World seed (`WorldGenLevel.getSeed`) for seed-derived feature noise.
    fn world_seed(&self) -> i64 {
        0
    }
    /// `Level.getDayTime` (the overworld clock driving the day timeline's
    /// environment attributes, e.g. eyeblossoms opening at night).
    fn day_time(&self) -> i64 {
        6000
    }
    /// `EnvironmentAttributes.EYEBLOSSOM_OPEN` at `pos`
    /// (`EyeblossomBlock.tryChangingState`, `FlowerPotBlock.randomTick`):
    /// `Some(true)` opens, `Some(false)` closes, `None` (`TriState.DEFAULT`,
    /// outside the day timeline) leaves the flower as it is. The default is
    /// the built-in `minecraft:day` timeline's window (12600..23401); a level
    /// sampling its own environment attributes — a data pack's timeline,
    /// biome or dimension layer included — overrides it.
    fn eyeblossom_open(&self, _pos: BlockPos) -> Option<bool> {
        eyeblossom_open_window(self.dimension_type(), self.day_time())
    }
}

/// The built-in `minecraft:day` timeline's `EYEBLOSSOM_OPEN` window (open
/// from 12600 to 23400), `None` where the timeline is absent: the answer
/// [`LevelAccess::eyeblossom_open`]'s default gives.
pub(crate) fn eyeblossom_open_window(facts: &DimensionFacts, day_time: i64) -> Option<bool> {
    facts
        .has_timeline("minecraft:day")
        .then(|| (12600..23401).contains(&day_time.rem_euclid(24000)))
}

/// Raw brightness as `Level.getRawBrightness(pos, skyDarken)`.
pub fn raw_brightness<L: LevelAccess + ?Sized>(level: &L, pos: BlockPos, sky_darken: i32) -> i32 {
    (level.sky_light(pos) - sky_darken).max(level.block_light(pos))
}

/// Access only the gameplay fields needed by level behaviour tables.
/// Accepted sources include the shared gameplay decoder and the client's compact projection.
pub trait GameplayStateSource {
    fn flag(&self, name: &str) -> bool;
    /// Deferred loaders can keep the final bit layout through to the world load.
    fn gameplay_flags(&self) -> u32 {
        let mut flags = 0;
        for (name, bit) in data::state_flags::GAMEPLAY {
            if self.flag(name) {
                flags |= bit;
            }
        }
        flags
    }
    fn unsigned(&self, name: &str) -> u64;
    fn number(&self, name: &str) -> f64;
    fn text(&self, name: &str) -> &str;
    fn sound_number(&self, name: &str) -> f64;
    fn sound_id(&self, name: &str) -> &str;
}

/// Named hot-path tags, resolved from `all_tags` on either load path.
/// Missing tags stay absent rather than being replaced with empty sets.
struct HotTags {
    fire: Option<Arc<data::BlockSet>>,
    lava_fire_spread: Option<Arc<data::BlockSet>>,
    all_hanging_signs: Option<Arc<data::BlockSet>>,
    wall_hanging_signs: Option<Arc<data::BlockSet>>,
    speleothems: Option<Arc<data::BlockSet>>,
    nether_portal_frame: Option<Arc<data::BlockSet>>,
}

impl HotTags {
    fn resolve(all_tags: &HashMap<String, Arc<data::BlockSet>>) -> Self {
        let tag = |name| all_tags.get(name).cloned();
        Self {
            fire: tag("minecraft:fire"),
            lava_fire_spread: tag("minecraft:blocks_lava_fire_spread"),
            all_hanging_signs: tag("minecraft:all_hanging_signs"),
            wall_hanging_signs: tag("minecraft:wall_hanging_signs"),
            speleothems: tag("minecraft:speleothems"),
            nether_portal_frame: tag("minecraft:nether_portal_frame"),
        }
    }
}

/// Immutable vanilla block-behaviour tables. Build once with [`Behaviours::load`].
pub struct Behaviours {
    pub table: StateTable,
    pub props: Props,
    pub named: Named,
    pub tags: Tags,
    all_tags: HashMap<String, Arc<data::BlockSet>>,
    hot_tags: HotTags,
    /// Per state, equal rows kept once (see [`horizon_core::interned_table`]).
    facts: horizon_core::interned_table::InternedTable<StateFacts>,
    /// Per state, the reaction a piston reads: the facts' `push`, or a part's answer.
    resolved_push: Vec<piston_reactions::CachedReaction>,
    shapes: Vec<VoxelShape>,
    shape_info: Vec<data::ShapeInfo>,
    pub fluid_tags: data::FluidTags,
    fluid_definitions: HashMap<String, crate::fluid_definitions::FluidDefinition>,
    blocks: Vec<BlockData>,
    items: HashMap<String, ItemBinding>,
    /// Item tags (`data/minecraft/tags/item`), by tag id, for the
    /// `ItemStack.is(TagKey)` checks block behaviour makes (the statue's
    /// `#minecraft:axes`).
    pub(crate) item_tags: HashMap<String, HashSet<String>>,
    potted_by_content: HashMap<BlockId, BlockId>,
    liquid_blocks: FluidBlockBindings,
    /// The mods' declared fluid reactions; never part of a snapshot.
    fluid_interactions: fluid_interactions::FluidInteractions,
    /// Uncached (position- or block-entity-dependent) collision shapes.
    dynamic: HashMap<BlockStateId, crate::dynamic_support::DynamicSupport>,
    occlusion_cache: RwLock<HashMap<(i32, i32, u8), bool>>,
    growth: growth::Growth,
    /// `quiet_shape_update`'s rows, made when world generation first asks.
    quiet_shapes: std::sync::OnceLock<Box<[shapes::QuietShape]>>,
    /// The open world's NeoForge block data maps.
    block_maps: block_maps::Slot,
}

impl Behaviours {
    /// Registered fluid state definitions from the prepared behavior data.
    pub fn fluid_definitions(&self) -> &HashMap<String, crate::fluid_definitions::FluidDefinition> {
        &self.fluid_definitions
    }

    /// Load from a prepared client resource directory (`.local/horizon-client/<version>`).
    pub fn load(registry: &BlockRegistry, resources_dir: &Path) -> io::Result<Self> {
        data::load(registry, resources_dir)
    }
    /// Reuse the client's typed gameplay projection while it is borrowed from the JSON bytes.
    pub fn load_with_gameplay<G: GameplayStateSource>(
        registry: &BlockRegistry,
        resources_dir: &Path,
        behaviour: &serde_json::Value,
        gameplay: &[G],
    ) -> io::Result<Self> {
        data::load_with_gameplay(registry, resources_dir, behaviour, gameplay)
    }
    /// [`Self::load`] with the collision shapes the game's collision registry
    /// already resolved from `cached-collision.nbt`. `read` is
    /// `data::snapshots::collision_stamps` from before it did; without it no
    /// snapshot is stored.
    pub fn load_with_shapes(
        registry: &BlockRegistry,
        resources_dir: &Path,
        shapes: &crate::collision::CachedCollisionRegistry,
        read: Option<&data::snapshots::SourceStamps>,
    ) -> io::Result<Self> {
        data::load_with_shapes(registry, resources_dir, shapes, read)
    }
    /// [`Self::load_with_gameplay`] with the collision shapes already resolved
    /// too. `read` stamps the sources of all three arguments from before they
    /// were read; without it no snapshot is stored.
    pub fn load_with_gameplay_and_shapes<G: GameplayStateSource>(
        registry: &BlockRegistry,
        resources_dir: &Path,
        behaviour: &serde_json::Value,
        gameplay: &[G],
        shapes: &crate::collision::CachedCollisionRegistry,
        read: Option<&data::snapshots::SourceStamps>,
    ) -> io::Result<Self> {
        data::load_with_gameplay_and_shapes(
            registry,
            resources_dir,
            behaviour,
            gameplay,
            shapes,
            read,
        )
    }

    pub fn load_with_behaviour_json(
        registry: &BlockRegistry,
        resources_dir: &Path,
        behaviour: &serde_json::Value,
    ) -> io::Result<Self> {
        data::load_with_behaviour_json(registry, resources_dir, behaviour)
    }

    /// Keep snapshots of the resolved tables and the block-state registry in
    /// `dir` (a game folder's `.horizon-cache`), so later launches of the same
    /// build restore them instead of resolving the resources again. Without
    /// it, [`Self::load`] and `data::load_registry` never cache.
    pub fn set_cache_dir(dir: std::path::PathBuf) {
        data::set_cache_dir(dir);
    }
    pub fn facts(&self, state: BlockStateId) -> &StateFacts {
        &self.facts[state.0 as usize]
    }
    pub fn block_data(&self, block: BlockId) -> &BlockData {
        &self.blocks[block.0 as usize]
    }
    pub fn data(&self, state: BlockStateId) -> &BlockData {
        self.block_data(self.table.block(state))
    }
    /// Java's `instanceof AnvilBlock` (the falling block's impact and wear;
    /// `BlockTags.ANVIL` holds exactly vanilla's three anvils).
    pub fn is_anvil(&self, state: BlockStateId) -> bool {
        self.data(state).is(classes::Class::Anvil)
    }
    /// Java's `state.is(BlockTags.ANVIL)`: the datapack tag, which a content
    /// block joins only by adding itself to it. Vanilla reads the tag for a
    /// falling block's saved `HurtEntities` default and for its wear chance.
    pub fn is_anvil_tag(&self, state: BlockStateId) -> bool {
        self.tag("minecraft:anvil")
            .is_some_and(|anvils| anvils.contains(self.block(state)))
    }
    pub fn block(&self, state: BlockStateId) -> BlockId {
        self.table.block(state)
    }
    /// The states whose own block template asks the ground it stands on: the live game
    /// dispatches that ask on `Class::Vegetation` (`Sim::can_survive`, then
    /// `Sim::may_place_on`, `survive.rs`), whose `canSurvive` asks the soil's parts and
    /// then the plant's. A block whose chain holds no such class never asks, whatever
    /// stands under it, so only these states reach a survival table's ground hooks
    /// (#17943).
    pub fn states_asking_their_ground(&self) -> StateSet {
        (0..self.table.state_count())
            .map(|id| BlockStateId(id as u32))
            .filter(|state| self.data(*state).is(classes::Class::Vegetation))
            .collect()
    }
    pub fn item_binding(&self, item: &str) -> Option<&ItemBinding> {
        self.items.get(item)
    }
    /// `ItemStack.is(..)` against the loaded item tags.
    pub(crate) fn item_in_tag(&self, tag: &str, item: &str) -> bool {
        self.item_tags
            .get(tag)
            .is_some_and(|members| members.contains(item))
    }
    /// FlowerPotBlock.POTTED_BY_CONTENT: the potted flower pot block that
    /// holds plant, if any.
    pub fn potted_block(&self, plant: BlockId) -> Option<BlockId> {
        self.potted_by_content.get(&plant).copied()
    }
    /// Java's `state.getBlock() instanceof ChestBlock`: the class, never the
    /// name, so a content block of a chest's template answers true and a block
    /// whose id only ends in a chest's name does not.
    pub fn is_chest_block(&self, state: BlockStateId) -> bool {
        self.data(state).is(classes::Class::Chest)
    }
    pub fn tag(&self, name: &str) -> Option<&data::BlockSet> {
        self.all_tags.get(name).map(|s| &**s)
    }
    pub fn fluid(&self, state: BlockStateId) -> FluidState {
        self.facts(state).fluid
    }
    /// `FluidState.createLegacyBlock`.
    pub fn legacy_block(&self, fluid: FluidState) -> BlockStateId {
        self.liquid_blocks.block(fluid)
    }
    /// Cached collision shape (`getCollisionShape(level, pos)` for states whose
    /// shape does not depend on the world); None for dynamic shapes.
    pub fn collision_shape(&self, state: BlockStateId) -> Option<&VoxelShape> {
        let index = self.facts(state).shape;
        (index >= 0).then(|| &self.shapes[index as usize])
    }
    /// Precomputed shape queries; dynamic shapes read as empty.
    pub fn shape_info(&self, state: BlockStateId) -> data::ShapeInfo {
        let index = self.facts(state).shape;
        if index < 0 {
            data::ShapeInfo::default()
        } else {
            self.shape_info[index as usize]
        }
    }
    pub(crate) fn has_flag(&self, state: BlockStateId, flag: u32) -> bool {
        self.facts(state).flags & flag != 0
    }
    pub fn is_air(&self, state: BlockStateId) -> bool {
        self.has_flag(state, data::state_flags::AIR)
    }
    pub fn is_solid(&self, state: BlockStateId) -> bool {
        self.has_flag(state, data::state_flags::SOLID)
    }
    pub fn is_replaceable(&self, state: BlockStateId) -> bool {
        self.has_flag(state, data::state_flags::REPLACEABLE)
    }
    pub fn is_randomly_ticking(&self, state: BlockStateId) -> bool {
        self.has_flag(state, data::state_flags::RANDOM_TICKS)
    }
    /// Java's `instanceof ShulkerBoxBlock` (`ShulkerBoxBlockEntity`'s slots,
    /// the dropped box's contents).
    pub fn is_shulker_box(&self, state: BlockStateId) -> bool {
        self.data(state).is(classes::Class::ShulkerBox)
    }
    /// Whether the exported vanilla support cache can answer for this state.
    pub fn has_cached_support(&self, state: BlockStateId) -> bool {
        !self.data(state).dynamic_shape && self.facts(state).sturdy & (1 << 30) == 0
    }
    /// `isFaceSturdy(level, pos, direction, FULL)` from the empty-level cache.
    pub fn is_face_sturdy(&self, state: BlockStateId, direction: Direction) -> bool {
        self.facts(state).sturdy & (1 << direction as u32) != 0
    }
    pub fn is_face_sturdy_center(&self, state: BlockStateId, direction: Direction) -> bool {
        self.facts(state).sturdy & (1 << (6 + direction as u32)) != 0
    }
    pub fn is_face_sturdy_rigid(&self, state: BlockStateId, direction: Direction) -> bool {
        self.facts(state).sturdy & (1 << (12 + direction as u32)) != 0
    }
    /// Tick type ID of a fluid for [`Ticks::schedule_fluid`].
    pub fn fluid_kind(&self, state: BlockStateId) -> FluidKind {
        self.fluid(state).kind()
    }
}

/// Level mutation entry points (all keep vanilla update semantics).
impl Behaviours {
    /// `Level.setBlock(pos, state, flags)` with vanilla's update limit (512).
    /// Returns false when nothing was written (unloaded, out of bounds, or
    /// the state was already present).
    pub fn set_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
        flags: i32,
    ) -> bool {
        self.sim(level, ticks).set_block(pos, state, flags)
    }
    /// [`set_block`](Self::set_block) on a scratch level: signals are read from `live`, ticks are
    /// scheduled in `scratch`.
    pub fn set_block_dry<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        live: &Ticks,
        scratch: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
        flags: i32,
    ) -> bool {
        self.dry_sim(level, live, scratch)
            .set_block(pos, state, flags)
    }
    /// `CopperChestBlock.getFromCopperBlock(copperBlock, facing, level, pos)`.
    pub fn copper_chest_from_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        copper: BlockStateId,
        facing: Direction,
        pos: BlockPos,
    ) -> Option<BlockStateId> {
        self.sim(level, ticks)
            .copper_chest_from_block(copper, facing, pos)
    }
    /// `Level.removeBlock(pos, movedByPiston)`: replace with the fluid's block.
    pub fn remove_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        moved_by_piston: bool,
    ) -> bool {
        self.sim(level, ticks).remove_block(pos, moved_by_piston)
    }
    /// `Level.destroyBlock(pos, dropResources)`: destroy particles (2001),
    /// optional drops, and replacement by the block's fluid.
    pub fn destroy_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        drop: bool,
    ) -> bool {
        self.sim(level, ticks)
            .destroy_block(pos, drop, flags::UPDATE_LIMIT)
    }
    /// `Level.destroyBlock(pos, dropResources, entity)`: [`Self::destroy_block`]
    /// with an optional breaking entity attributed on the `minecraft:block_destroy` game event.
    pub fn destroy_block_with_entity<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        drop: bool,
        has_entity: bool,
    ) -> bool {
        self.sim(level, ticks)
            .destroy_block_with_entity(pos, drop, has_entity, flags::UPDATE_LIMIT)
    }
    /// `Block.dropResources(state, level, pos)`: the loot of `state` at `pos`, with what the
    /// block entity there copies into it, as `destroy_block` drops it (nothing under
    /// `doTileDrops` false), without touching the block.
    pub fn drop_resources<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        self.sim(level, ticks).drop_resources(state, pos);
    }
    /// A player breaking a block (`playerWillDestroy` + `Level.destroyBlock`
    /// without drops; the caller handles the player's loot/tool). Double
    /// blocks (doors, tall plants, beds) remove their other half as vanilla.
    pub fn player_destroy_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        creative: bool,
        correct_tool: bool,
        source: Option<LevelEventPlayer>,
    ) -> bool {
        self.sim(level, ticks)
            .player_destroy(pos, None, creative, correct_tool, source)
    }
    /// [`Self::player_destroy_block`] after the caller ran a block's own `playerWillDestroy`
    /// steps: `will_destroy` is the state they hand on to `Block.playerWillDestroy` (the original
    /// tripwire that shears disarmed in the world, a decorated pot cracked), which its particles
    /// and `block_destroy` game event carry instead of the block now in the world.
    pub fn player_destroy_block_as<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        will_destroy: BlockStateId,
        creative: bool,
        correct_tool: bool,
        source: Option<LevelEventPlayer>,
    ) -> bool {
        self.sim(level, ticks).player_destroy(
            pos,
            Some(will_destroy),
            creative,
            correct_tool,
            source,
        )
    }
    /// `IceBlock.playerDestroy` after the drops: mined ice melts into water
    /// unless the tool prevents ice melting (silk touch). `destroyed` is the
    /// state that was broken.
    pub fn ice_destroyed_by_player<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        destroyed: BlockStateId,
        prevents_melting: bool,
    ) {
        self.sim(level, ticks)
            .ice_destroyed_by_player(pos, destroyed, prevents_melting);
    }
    /// `BrittleIceBlock.stepOn` for an entity that may crack the ice at `pos`.
    pub fn brittle_ice_step<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        self.sim(level, ticks).brittle_ice_step(pos);
    }
    /// `TurtleEggBlock.playerDestroy` after the drops: a mined stack of eggs
    /// loses one egg and the rest stay. `destroyed` is the state that was broken.
    pub fn turtle_egg_destroyed_by_player<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        destroyed: BlockStateId,
    ) {
        self.sim(level, ticks)
            .turtle_egg_destroyed_by_player(pos, destroyed);
    }
    /// `BaseFireBlock.getState(level, pos)`: soul fire on its base blocks,
    /// otherwise fire shaped by its neighbours.
    pub fn fire_state_for<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> BlockStateId {
        self.sim(level, ticks).fire_state_for(pos)
    }
    /// `BaseFireBlock.canBePlacedAt(level, pos, forwardDirection)`.
    pub fn fire_can_be_placed_at<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        forward: horizon_core::geometry::Direction,
    ) -> bool {
        self.sim(level, ticks).fire_can_be_placed_at(pos, forward)
    }
    /// `PortalShape.findAnyShape`: the frame rectangle around `pos` on one
    /// axis, valid or not.
    pub fn portal_shape<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        x_axis: bool,
    ) -> portal::PortalShape {
        self.sim(level, ticks).find_portal_shape(pos, x_axis)
    }
    /// `PortalShape.findEmptyPortalShape`: a valid frame with no portal block,
    /// trying the preferred axis first.
    pub fn empty_portal_shape<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        x_axis: bool,
    ) -> Option<portal::PortalShape> {
        self.sim(level, ticks).find_empty_portal_shape(pos, x_axis)
    }
    /// `PortalShape.createPortalBlocks`: fill the frame with portal blocks.
    pub fn create_portal_blocks<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        shape: &portal::PortalShape,
    ) {
        self.sim(level, ticks).create_portal_blocks(shape);
    }
    /// `BlockState.canSurvive(level, pos)`.
    pub fn can_survive<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) -> bool {
        self.sim(level, ticks).can_survive(state, pos)
    }
    /// `BlockState.updateShape(level, ticks, pos, direction, neighbourPos,
    /// neighbourState, random)`: the state `state` at `pos` would take after its
    /// neighbour in `direction` became `neighbour` (ticks it requests are queued).
    pub fn update_shape<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        state: BlockStateId,
        pos: BlockPos,
        direction: Direction,
        neighbour_pos: BlockPos,
        neighbour: BlockStateId,
    ) -> BlockStateId {
        self.sim(level, ticks)
            .update_shape(state, pos, direction, neighbour_pos, neighbour)
    }
    /// `Block.updateFromNeighbourShapes`: a state adjusted to its neighbours.
    pub fn update_from_neighbour_shapes<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) -> BlockStateId {
        self.sim(level, ticks)
            .update_from_neighbour_shapes(state, pos)
    }
    /// `ServerLevel.updateNeighboursOnBlockSet`: what `/setblock` and `/fill` do for a block once it is in
    /// and its shape updates are done. They place it with `UPDATE_CLIENTS` and not `UPDATE_NEIGHBORS`, so
    /// `setBlock` notified no one: the replaced block's `affectNeighborsAfterRemoval` (when the block
    /// changed), then the neighbours' notice with the new block as its source, then the comparators' of a
    /// block with an analog output.
    pub fn update_neighbours_on_block_set<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        old: BlockStateId,
    ) {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        let block = sim.block_of(state);
        if sim.block_of(old) != block {
            sim.affect_neighbors_after_removal(old, pos, false);
        }
        sim.update_neighbors_at(pos, block);
        if sim.has_analog_output(state) {
            sim.update_neighbour_for_output_signal(pos, block);
        }
    }
    /// `ShulkerBoxBlockEntity.doNeighborUpdates`: the box's collision shape
    /// changes with its lid, so the neighbours' shapes are updated (flag 3)
    /// and then their `neighborChanged` runs, at the four points in `tick`
    /// where the lid starts or finishes opening or closing.
    pub fn shulker_neighbor_updates<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        let mut sim = self.sim(level, ticks);
        sim.update_neighbour_shapes(state, pos, 3, flags::UPDATE_LIMIT);
        let block = sim.block_of(state);
        sim.update_neighbors_at(pos, block);
    }
    /// `Level.updateNeighborsAt(pos, block)`: notify the six neighbours.
    pub fn update_neighbors_at<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        block: BlockId,
    ) {
        self.sim(level, ticks).update_neighbors_at(pos, block);
    }
    /// `LecternBlock.updateBelow` after a page or book changes.
    pub fn lectern_update_below<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        self.sim(level, ticks).lectern_update_below(pos, state);
    }
    /// `TrappedChestBlockEntity.signalOpenCount` after its opener count changes.
    pub fn trapped_chest_update_neighbors<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        self.sim(level, ticks)
            .trapped_chest_update_neighbors(pos, state);
    }
    /// `LightningRodBlock.updateNeighbours` after a strike.
    pub fn lightning_rod_update_neighbors<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        self.sim(level, ticks)
            .lightning_rod_update_neighbors(pos, state);
    }
    /// `Level.updateNeighbourForOutputSignal(pos, block)` for the block at
    /// `pos`: comparators beside it (or behind a conductor there) read their
    /// input again.
    pub fn update_neighbour_for_output_signal<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        let mut sim = self.sim(level, ticks);
        let block = self.block(sim.state(pos));
        sim.update_neighbour_for_output_signal(pos, block);
    }
    /// `update` from `pos` (`Level.updateNeighborsAt`, `updateNeighborsAtExceptFromFacing` or
    /// `updateNeighbourForOutputSignal`), `block` the block that changed there.
    pub fn neighbour_update<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        block: BlockId,
        update: NeighbourUpdate,
    ) {
        self.sim(level, ticks).neighbour_update(pos, block, update);
    }
    /// `Level.neighborChanged(pos, block)`: the block at `pos` hears that `block` beside it
    /// changed, as a diode tells the block in front of it.
    pub fn neighbor_changed_at<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        block: BlockId,
    ) {
        self.sim(level, ticks).neighbor_changed_at(pos, block);
    }
    /// `Level.scheduleTick(pos, block, delay)` for the block at `pos`.
    pub fn schedule_tick<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        delay: i32,
    ) {
        let mut sim = self.sim(level, ticks);
        let block = self.block(sim.state(pos));
        sim.schedule_tick(pos, block, delay);
    }
    /// `BlockState.handleNeighborChanged(level, pos, changedBlock, orientation, movedByPiston)`
    /// for the state currently at `pos`.
    pub fn handle_neighbor_changed<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        changed: BlockId,
    ) {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        sim.neighbor_changed(state, pos, changed, false);
    }
    /// Entity collision with a block (`entityInside`) for the entity-sensing
    /// blocks: pressure plates, tripwires and buttons hit by arrows are
    /// re-evaluated through [`LevelAccess::count_entities`].
    pub fn entity_inside<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        self.sim(level, ticks).entity_inside(pos);
    }
    /// [`Self::entity_inside`] for an entity whose move met the block's shape,
    /// wherever it ended: `TripWireBlock.entityInside` presses the wire for
    /// that entity alone, without looking for what is inside it.
    pub fn entity_crossed<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        self.sim(level, ticks).entity_crossed(pos);
    }
    /// Whether [`Self::entity_inside`] may do anything at a block of `state`:
    /// the entity-sensing blocks' classes it looks for. At any other block it
    /// only reads the state.
    pub fn senses_entities(&self, state: BlockStateId) -> bool {
        let data = self.data(state);
        data.is(classes::Class::BasePressurePlate)
            || data.is(classes::Class::DetectorRail)
            || data.is(classes::Class::Button)
            || data.is(classes::Class::TripWire)
    }
    /// `LilyPadBlock.entityInside` for a boat whose box is inside `pos`.
    pub fn boat_inside<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        self.sim(level, ticks).boat_inside(pos);
    }
    /// Whether a falling block breaks a block of `state` it is inside
    /// ([`Self::falling_block_inside`]): frogspawn.
    pub fn breaks_for_falling_block(&self, state: BlockStateId) -> bool {
        self.data(state).is(classes::Class::Frogspawn)
    }
    /// `FrogspawnBlock.entityInside` for a falling block whose box is inside `pos`.
    pub fn falling_block_inside<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        self.sim(level, ticks).falling_block_inside(pos);
    }
    /// `DaylightDetectorBlock.tickEntity` of the daylight detector at `pos`:
    /// its signal follows the sky every 20 game ticks. The detector's ticker
    /// exists only where the dimension has sky light.
    pub fn tick_daylight_detector<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        if !level.dimension_type().height.has_skylight || level.game_time() % 20 != 0 {
            return;
        }
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        if sim.b.data(state).is(classes::Class::DaylightDetector) {
            sim.daylight_detector_update_signal(pos, state);
        }
    }
    /// `BigDripleafBlock.entityInside` for an entity whose box is inside
    /// `pos`: whether it is on the ground and its feet's y (`canEntityTilt`).
    /// `entity` is its id.
    pub fn entity_on_big_dripleaf<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        on_ground: bool,
        feet_y: f64,
        entity: u32,
    ) {
        self.sim(level, ticks)
            .big_dripleaf_entity_inside(pos, on_ground, feet_y, entity);
    }
    /// `BigDripleafBlock.onProjectileHit`: true when a projectile hit a leaf.
    /// Unlike entityInside, this tilts powered leaves too. `projectile` is its id.
    pub fn big_dripleaf_projectile_hit<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        projectile: u32,
    ) -> bool {
        self.sim(level, ticks)
            .big_dripleaf_projectile_hit(pos, projectile)
    }
    /// `BellBlock.onProjectileHit` for a projectile that hit `face` of the
    /// block at `pos` at height `hit_y`. False when the block is not a bell
    /// or the hit missed the bell proper.
    pub fn bell_projectile_hit<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        face: Direction,
        hit_y: f64,
    ) -> bool {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        self.data(state).is(classes::Class::Bell)
            && sim.bell_hit(pos, state, face, hit_y - f64::from(pos.y))
    }
    /// `BellBlock.attemptToRing(entity, level, pos, null)`: a mob rings the
    /// bell from its facing. False when the block at `pos` is not a bell.
    pub fn bell_attempt_to_ring<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> bool {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        if !self.data(state).is(classes::Class::Bell) {
            return false;
        }
        let facing = sim.b.facing(state);
        sim.bell_ring(pos, state, facing);
        true
    }
    /// Redstone signal queries (`SignalGetter`).
    pub fn has_neighbor_signal<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> bool {
        self.sim(level, ticks).has_neighbor_signal(pos)
    }
    pub fn best_neighbor_signal<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> i32 {
        self.sim(level, ticks).best_neighbor_signal(pos)
    }
    pub fn best_own_or_neighbor_signal<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> i32 {
        self.sim(level, ticks).best_own_or_neighbor_signal(pos)
    }
    /// `BlockState.onProjectileHit` of a target block (`TargetBlock`) hit by
    /// a projectile at `location` on the face with normal `face`; `arrow`
    /// for an `AbstractArrow`. Returns the output strength, or None when the
    /// block at `pos` is not a target block.
    pub fn target_projectile_hit<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        location: [f64; 3],
        face: [i32; 3],
        arrow: bool,
    ) -> Option<i32> {
        self.sim(level, ticks)
            .target_projectile_hit(pos, location, face, arrow)
    }
}

/// One mutable view used by the ported behaviour code.
pub(crate) struct Sim<'a, L: LevelAccess + ?Sized> {
    pub b: &'a Behaviours,
    pub level: &'a mut L,
    pub ticks: &'a mut Ticks,
    /// Optional read-only ticks used for signal inputs (`comparator_outputs`,
    /// `moving_pistons`) when a dry-run query borrows live signal state while
    /// writing any scheduled ticks into a separate scratch `Ticks`.
    pub(crate) signal_ticks: Option<&'a Ticks>,
    /// `RedstoneWireBlock.shouldSignal` is false while a wire samples its
    /// neighbours (`getBlockSignal`).
    pub wire_signal_off: std::cell::Cell<bool>,
    /// `ScaffoldingBlockItem.updatePlacementContext` stepped out of bounds
    /// above the build limit during this placement, so vanilla would have
    /// told the placing server player (`sendBuildLimitMessage`).
    pub scaffolding_too_high: bool,
    /// Where `set_placed_by` is writing the second half of a placed block, whose
    /// block entity the write makes too (`LevelAccess::ensure_companion_block_entity`).
    pub(crate) companion: Option<BlockPos>,
    /// Set while a placement a caller reviews is resolved (`Behaviours::review_placement`).
    pub(crate) resolving: Option<place::Resolving>,
    /// Local directions for the current scheduled fluid tick. Block updates stay in world space.
    fluid_gravity: fluids::Gravity,
}
/// A read-only view of a level for the queries that change nothing: `SignalGetter`,
/// and the block, shape and moving-piston reads its wire connections ask. `Sim`
/// reads through one (`Sim::signals`), so a caller that holds the level shared, such
/// as a mod's read, gets the game's own answer.
pub struct Signals<'a, L: signal_access::SignalAccess + ?Sized> {
    pub(crate) b: &'a Behaviours,
    pub(crate) level: &'a L,
    pub(crate) ticks: &'a Ticks,
    /// `RedstoneWireBlock.shouldSignal` is false while a wire samples its
    /// neighbours (`getBlockSignal`).
    pub(crate) wire_signal_off: bool,
}
impl<'a, L: LevelAccess + ?Sized> Sim<'a, L> {
    /// The ticks to read signals from: a dry run's live ones, not its scratch ones.
    pub(crate) fn read_ticks(&self) -> &Ticks {
        self.signal_ticks.unwrap_or(&*self.ticks)
    }
    /// This simulation's level, read-only.
    pub(crate) fn signals(&self) -> Signals<'_, L> {
        Signals {
            b: self.b,
            level: &*self.level,
            ticks: self.read_ticks(),
            wire_signal_off: self.wire_signal_off.get(),
        }
    }
}
impl Behaviours {
    /// `level` read through the game's `SignalGetter`, for a caller holding it shared.
    pub fn signals<'a, L: signal_access::SignalAccess + ?Sized>(
        &'a self,
        level: &'a L,
        ticks: &'a Ticks,
    ) -> Signals<'a, L> {
        Signals {
            b: self,
            level,
            ticks,
            wire_signal_off: false,
        }
    }
    pub(crate) fn sim<'a, L: LevelAccess + ?Sized>(
        &'a self,
        level: &'a mut L,
        ticks: &'a mut Ticks,
    ) -> Sim<'a, L> {
        Sim {
            b: self,
            level,
            ticks,
            signal_ticks: None,
            wire_signal_off: std::cell::Cell::new(false),
            scaffolding_too_high: false,
            companion: None,
            resolving: None,
            fluid_gravity: fluids::Gravity(Direction::Down),
        }
    }
    /// [`sim`](Self::sim) for a dry run: signals are read from `live`, ticks are scheduled in
    /// `scratch`.
    pub(crate) fn dry_sim<'a, L: LevelAccess + ?Sized>(
        &'a self,
        level: &'a mut L,
        live: &'a Ticks,
        scratch: &'a mut Ticks,
    ) -> Sim<'a, L> {
        Sim {
            signal_ticks: Some(live),
            ..self.sim(level, scratch)
        }
    }
}

#[cfg(test)]
mod dimension_key_tests {
    use super::*;

    static SEA_LEVEL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct SeaLevelTestGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        previous: HashMap<LevelKey, i32>,
    }

    impl SeaLevelTestGuard {
        fn new() -> Self {
            let lock = SEA_LEVEL_TEST_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let previous = std::mem::take(&mut *sea_levels_mut());
            Self {
                _lock: lock,
                previous,
            }
        }
    }

    impl Drop for SeaLevelTestGuard {
        fn drop(&mut self) {
            *sea_levels_mut() = std::mem::take(&mut self.previous);
        }
    }

    /// A registered level has its own sea level; any other has its built-in level's, and the
    /// table clears.
    #[test]
    fn a_registered_level_has_its_own_sea_level() {
        let _guard = SeaLevelTestGuard::new();
        let pocket = LevelKey::parse("test:sea_pocket").unwrap();
        assert_eq!(sea_level_of(pocket), 63);
        assert_eq!(registered_sea_level(pocket), None);
        set_sea_levels(vec![(pocket, 120)]);
        assert_eq!(sea_level_of(pocket), 120);
        assert_eq!(registered_sea_level(pocket), Some(120));
        assert_eq!(sea_level_of(LevelKey::NETHER), 32);
        set_sea_levels(Vec::new());
        assert_eq!(sea_level_of(pocket), 63);
    }

    #[test]
    fn a_built_in_level_keeps_the_sea_level_its_generator_registered() {
        let _guard = SeaLevelTestGuard::new();
        // A superflat Overworld builds with -63, not the Overworld's 63.
        register_sea_level(LevelKey::OVERWORLD, -63);
        assert_eq!(sea_level_of(LevelKey::OVERWORLD), -63);
        assert_eq!(sea_level_of(LevelKey::NETHER), 32);
        set_sea_levels(Vec::new());
        assert_eq!(sea_level_of(LevelKey::OVERWORLD), 63);
    }

    #[test]
    fn external_client_session_hides_but_preserves_local_snow_offset() {
        let key = LevelKey::parse("test:external_session_snow").unwrap();
        let previous_offset = tectonic_snow_start_offset_of(key);
        let previous_external =
            EXTERNAL_CLIENT_SESSION.swap(true, std::sync::atomic::Ordering::Relaxed);
        register_tectonic_snow_start_offset(key, Some(128));

        assert_eq!(client_tectonic_snow_start_offset_of(key), None);
        assert_eq!(tectonic_snow_start_offset_of(key), Some(128));

        register_tectonic_snow_start_offset(key, previous_offset);
        EXTERNAL_CLIENT_SESSION.store(previous_external, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn dimension_and_key_round_trip_and_sea_levels() {
        for (dim, key, sea) in [
            (Dimension::Overworld, LevelKey::OVERWORLD, 63),
            (Dimension::Nether, LevelKey::NETHER, 32),
            (Dimension::End, LevelKey::END, 0),
        ] {
            assert_eq!(dim.key(), key);
            assert_eq!(Dimension::of_level(key), dim);
            assert_eq!(vanilla_sea_level(key), sea);
        }
        let custom = LevelKey::parse("example:sky").unwrap();
        assert_eq!(Dimension::of_level(custom), Dimension::Custom(custom));
        assert_eq!(Dimension::Custom(custom).key(), custom);
        assert_eq!(vanilla_sea_level(custom), 63);
    }
}
#[cfg(test)]
mod block_entity_neighbor_tests;
mod piston_reactions;
