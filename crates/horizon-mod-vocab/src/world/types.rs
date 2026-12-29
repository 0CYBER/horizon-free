// Types that lived in the API root before the domain split.
use crate::*;

/// A saved fluid name retained for the lifetime of the process.
// no wire: decoding validates the u64 slot with UnresolvedFluid::from_slot on the host; wasm carries the host-issued opaque token without consulting guest tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: only trusted engine boundaries create handles
pub struct UnresolvedFluid(pub(crate) u64);

/// A dimension (`minecraft:the_nether`), as the game's table numbers it: a `LevelRef`'s identity.
/// A key stays the same dimension until the game exits; `key.id(host)` gives the name.
// no wire: decoding validates the u32 slot with DimensionKey::from_slot on the host; wasm carries the host-issued opaque token without consulting guest tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its field is private, so only the game's table creates a key
pub struct DimensionKey(pub(crate) u32);

/// Why a game rule category declaration was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GameRuleError {
    /// The identifier is invalid.
    InvalidId,
    /// The namespace does not belong to the declaring mod.
    ForeignNamespace,
    /// The category is already declared.
    Duplicate,
    /// An integer rule's `min` is above its `max`, or its default is outside `min..=max`.
    InvalidRange,
}

/// A boolean game rule declared by a mod.
// no wire: decoding validates the u32 slot with BoolGameRuleKey::from_slot on the host; wasm carries the host-issued opaque token without consulting guest tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: only the registration table creates keys
pub struct BoolGameRuleKey(pub(crate) u32);

/// An integer game rule declared by a mod with
/// [`Registrar::game_rule_int`](GameRulesRegistrar::game_rule_int).
// no wire: decoding validates the u32 slot with IntGameRuleKey::from_slot on the host; wasm carries the host-issued opaque token without consulting guest tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: only the registration table creates keys
pub struct IntGameRuleKey(pub(crate) u32);

/// A load-owned fluid identity requested through [`Registrar::fluid_key`](FluidsRegistrar::fluid_key) or resolved through
/// [`DataLoadContext::fluid_key`].
// no wire: decoding validates the u32 slot with FluidKey::from_slot on the host; wasm carries the host-issued opaque token without consulting guest tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: only the registration table creates keys
pub struct FluidKey(pub(crate) u32);

/// Sampling parameters for `LevelRef::find_closest_biome`, in blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct BiomeSearch {
    /// Centre of the sampled spiral, in block coordinates.
    pub origin: [i32; 3],
    /// Maximum horizontal search radius in blocks.
    pub radius: i32,
    /// Distance between sampled columns in blocks.
    pub horizontal_step: i32,
    /// Distance between sampled heights in blocks.
    pub vertical_step: i32,
}

impl BiomeSearch {
    /// Maximum potential biome samples in one synchronous search (65,536).
    /// Work is bounded before searching, even when the origin would match immediately.
    pub const MAX_SAMPLES: u64 = 65_536;

    /// The radius must be nonnegative and both sampling steps positive.
    /// A search returns `None` if `(2 * (radius / horizontal_step) + 1)^2`
    /// times `((dimension_height - 1) / vertical_step + 1)` exceeds [`Self::MAX_SAMPLES`].
    pub fn new(origin: [i32; 3], radius: i32, horizontal_step: i32, vertical_step: i32) -> Self {
        Self {
            origin,
            radius,
            horizontal_step,
            vertical_step,
        }
    }
}

/// The first matching sample in vanilla's closest-biome search order.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct BiomeSearchResult {
    /// Registry id of the matching biome.
    pub biome: String,
    /// Block coordinates of the matching sample.
    pub position: [i32; 3],
}

impl BiomeSearchResult {
    /// Pair a matching biome with its sampled position.
    pub fn new(biome: String, position: [i32; 3]) -> Self {
        Self { biome, position }
    }
}

/// Build range and sky properties of a loaded level's dimension type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LevelDimensionShape {
    /// Lowest buildable block Y.
    pub min_y: i32,
    /// Build height in blocks.
    pub height: i32,
    /// Height used by portals and chorus fruit.
    pub logical_height: i32,
    /// Whether the dimension has skylight.
    pub sky_light: bool,
    /// Whether the dimension has a ceiling.
    pub has_ceiling: bool,
}

impl LevelDimensionShape {
    /// Construct a dimension shape from its build and sky properties.
    pub fn new(
        min_y: i32,
        height: i32,
        logical_height: i32,
        sky_light: bool,
        has_ceiling: bool,
    ) -> Self {
        Self {
            min_y,
            height,
            logical_height,
            sky_light,
            has_ceiling,
        }
    }
}

/// A fluid state copied from the engine. For engine-built values, amount is zero exactly for
/// the empty fluid. A mod may change a placement event's copy; that mod-provided data is
/// forwarded to later Parts and is never consumed by the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct FluidState {
    /// Registered fluid identity.
    pub fluid: FluidKey,
    /// Fluid amount; zero only for empty, otherwise 1 through 8.
    pub amount: u8,
    /// Whether the fluid is falling.
    pub falling: bool,
    /// Whether the engine identifies this as a source.
    pub source: bool,
}

impl FluidState {
    /// Whether this is the empty fluid.
    pub fn is_empty(self) -> bool {
        self.amount == 0
    }
    /// Whether the engine identifies this state as a source.
    pub fn is_source(self) -> bool {
        self.source
    }
    /// Match carried vanilla properties locally. Unknown names or noncanonical values
    /// do not match. Validate against `host.fluid_states()` separately for indexed errors.
    /// `source` is `true` or `false` and `level` is the amount, `1` to `8` (`8` for a source);
    /// every state but the empty fluid's has both.
    pub fn matches(self, constraints: &[StateConstraint]) -> bool {
        constraints.iter().all(|c| match c.name.as_str() {
            "falling" if !self.is_empty() => c.value == if self.falling { "true" } else { "false" },
            "source" if !self.is_empty() => c.value == if self.source { "true" } else { "false" },
            "level" if !self.is_empty() => {
                (1..=8).contains(&self.amount) && c.value.as_bytes() == [b'0' + self.amount]
            }
            _ => false,
        })
    }
}

/// The empty frame a fire is about to fill with a nether portal, for
/// `portal_spawn` (`BlockEvent.PortalSpawnEvent.getPortalSize`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PortalShape {
    /// The portal runs along X (else along Z).
    pub x_axis: bool,
    /// Its bottom-left inside block.
    pub bottom_left: [i32; 3],
    /// The portal frame's inner width in blocks.
    pub width: i32,
    /// The portal frame's inner height in blocks.
    pub height: i32,
}

// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// A server explosion about to happen, for `explosion_start`
/// (`ServerLevel.explode`'s `ServerExplosion`).
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ExplosionStart<'a> {
    /// The level it happens in (`minecraft:overworld`).
    pub dimension: &'a str,
    /// The explosion's center in blocks.
    pub center: [f64; 3],
    /// The explosion's radius in blocks.
    pub radius: f32,
    /// It sets fires (`createFire`).
    pub fire: bool,
    /// What the explosion does to blocks.
    pub interaction: BlockInteraction,
    /// The damage type of its damage source (`minecraft:explosion`,
    /// `minecraft:player_explosion`, `minecraft:bad_respawn_point`).
    pub damage_type: &'a str,
    /// The entity that explodes (`getDirectSourceEntity`): a creeper, a wind
    /// charge, the bearer of Wind Charged, when Horizon tracks it.
    pub source: Option<u32>,
    /// `getIndirectSourceEntity`: a living source itself, a primed TNT's
    /// owner, or a projectile's living owner (a ghast for its fireball, a
    /// wither for its skull, the thrower of a wind charge).
    pub owner: Option<u32>,
}

/// One server world open or client level; it rejects a previous world's handles.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct WorldEpoch(pub(crate) u64);

impl WorldEpoch {
    /// Create an epoch for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(n: u64) -> Self {
        Self(n)
    }
    /// Read the epoch number.
    pub fn get(self) -> u64 {
        self.0
    }
}

/// A block in a dimension, vanilla's `GlobalPos`: the dimension's key
/// (`minecraft:the_nether`) and the block. The dimension is data, so it need
/// not be open; `host.level(&pos.dimension().to_string())` gives its level when it is.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct GlobalPos {
    pub(crate) dimension: Identifier,
    pub(crate) pos: BlockPos,
}

impl GlobalPos {
    /// A block in the dimension with key `dimension`.
    pub fn new(dimension: Identifier, pos: BlockPos) -> Self {
        Self { dimension, pos }
    }
    /// The dimension's key (`minecraft:overworld`).
    pub fn dimension(&self) -> &Identifier {
        &self.dimension
    }
    /// The block.
    pub fn pos(&self) -> BlockPos {
        self.pos
    }
}

impl std::hash::Hash for GlobalPos {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(
            &(self.dimension.namespace(), self.dimension.path(), self.pos),
            state,
        );
    }
}

/// A player's respawn point (`ServerPlayer.RespawnConfig`): the block they come back at, the
/// way they face there and whether it is forced (`/spawnpoint`) rather than a bed or anchor that
/// must still be there.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: a mod builds it with a literal; the game reads and writes the same three values
#[derive(horizon_mod_api_macros::Wire)]
pub struct PlayerRespawnConfig {
    /// The dimension and block.
    pub position: GlobalPos,
    /// The yaw in degrees (`Mth.wrapDegrees`, -180 to 180 when read).
    pub yaw: f32,
    /// Whether the point holds without its block (`/spawnpoint`).
    pub forced: bool,
}

/// A level of the open world, by its dimension (`minecraft:the_nether`).
/// `Host::level` makes one, and `entity.level(host)` gives an entity's.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct LevelRef {
    pub(crate) epoch: WorldEpoch,
    pub(crate) dimension: DimensionKey,
    /// Which open of a runtime level this names: 0 for a level every world has, the number the
    /// host gave one open of a level a mod created at run time.
    pub(crate) generation: u32,
}

impl LevelRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(epoch: WorldEpoch, dimension: DimensionKey) -> Self {
        Self::with_generation(epoch, dimension, 0)
    }
    /// Create a handle for one open of a runtime level.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn with_generation(epoch: WorldEpoch, dimension: DimensionKey, generation: u32) -> Self {
        Self {
            epoch,
            dimension,
            generation,
        }
    }
    /// The open of a runtime level the handle names; 0 for a level every world has.
    // hidden: a game-side helper; a handle of an earlier open reads as stale
    #[doc(hidden)]
    pub fn generation(self) -> u32 {
        self.generation
    }
    /// The level's dimension. `level.dimension().id(host)` gives its name.
    pub fn dimension(self) -> DimensionKey {
        self.dimension
    }
    /// The name of the level's dimension, for the game's own tables.
    // hidden: a game-side helper; mods ask the host
    #[doc(hidden)]
    pub fn dimension_id(self) -> &'static str {
        crate::content::registry_keys::dimension_id(self.dimension)
            .expect("the game's table made the key")
    }
    /// Draw from the level's own random stream (vanilla's `Level.random`), in vanilla's order:
    /// `draw` gets the stream and the level keeps it after. None where `random` is None.
    pub fn with_random<T>(
        self,
        host: &mut dyn ServerHost,
        draw: impl FnOnce(&mut LegacyRandom) -> T,
    ) -> Option<T> {
        let mut random = self.random(host)?;
        let drawn = draw(&mut random);
        self.set_random(host, random);
        Some(drawn)
    }
    /// The open of the world the handle belongs to.
    pub fn epoch(self) -> WorldEpoch {
        self.epoch
    }
}

/// A mod-owned watered area in one server level. Created by [`LevelRef::add_water_ticket`].
/// Explicit removal, owner disable and level unload invalidate it. Never saved.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct WaterTicket {
    pub(crate) level: LevelRef,
    pub(crate) id: u64,
}

impl WaterTicket {
    /// Construct a handle at the game boundary.
    // hidden: a game-side constructor; mods receive tickets from `add_water_ticket`
    #[doc(hidden)]
    pub fn new(level: LevelRef, id: u64) -> Self {
        Self { level, id }
    }
    /// The level this transient ticket belongs to.
    pub fn level(self) -> LevelRef {
        self.level
    }
    /// The session-only identity used by the game.
    // hidden: a game-side helper; mods use the handle's methods
    #[doc(hidden)]
    pub fn id(self) -> u64 {
        self.id
    }
}

/// A raid of a level (`Raid`), by the id `Raids` keeps it under, which the
/// raids file saves. `level.raid_at(host, pos)`, `level.raids(host)`,
/// `level.raid(host, id)` and `mob.raid(host)` make one. A handle resolves
/// again on each call: it reads as `None` or `false` once the raid is gone,
/// for a handle of an earlier open, for a closed level, and on a client.
/// Reads and writes reach parked server levels without moving them into place.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct RaidRef {
    pub(crate) level: LevelRef,
    pub(crate) id: i32,
}

impl RaidRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(level: LevelRef, id: i32) -> Self {
        Self { level, id }
    }
    /// The level the raid belongs to.
    pub fn level(self) -> LevelRef {
        self.level
    }
    /// The raid's id in its level (the `raid` argument of the raid hooks).
    pub fn id(self) -> i32 {
        self.id
    }
}

/// Where a raid stands (`Raid.RaidStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum RaidStatus {
    /// Waiting or fighting (`ONGOING`).
    Ongoing,
    /// Every wave was beaten (`VICTORY`).
    Victory,
    /// No villager is left or the time ran out (`LOSS`).
    Loss,
    /// Ended by `stop`, the `/raid stop` command or the `raids` rule (`STOPPED`).
    Stopped,
}

/// A chunk position in an open level. A handle may be kept after unloading;
/// reads resolve it again, returning `false` or `None` when it is no longer loaded.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct ChunkRef {
    pub(crate) level: LevelRef,
    pub(crate) pos: [i32; 2],
}

impl ChunkRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(level: LevelRef, pos: [i32; 2]) -> Self {
        Self { level, pos }
    }
    /// The chunk coordinates, `[x, z]`.
    pub fn pos(self) -> [i32; 2] {
        self.pos
    }
    /// The level containing the chunk.
    pub fn level(self) -> LevelRef {
        self.level
    }
}

/// A position in one open level's chunk change history. Retain the cursor returned by
/// `level_chunk_deltas` and pass it to the next call; do not persist it across game runs.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct ChunkDeltaCursor {
    level: LevelRef,
    map: u64,
    sequence: u64,
}

impl ChunkDeltaCursor {
    /// Capture the current position in a chunk map's journal, for the game.
    // hidden: used by the game's chunk journal, not part of the mod surface
    #[doc(hidden)]
    pub fn new(level: LevelRef, (map, sequence): (u64, u64)) -> Self {
        Self {
            level,
            map,
            sequence,
        }
    }

    /// The entry to replay from, if this cursor belongs to the requested level.
    // hidden: used by the game's chunk journal, not part of the mod surface
    #[doc(hidden)]
    pub fn for_level(self, level: LevelRef) -> Option<(u64, u64)> {
        (self.level == level).then_some((self.map, self.sequence))
    }
}

/// A changed chunk key and its current residency, not a historical event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ChunkDelta {
    /// The chunk coordinates, `[x, z]`.
    pub pos: [i32; 2],
    /// True for a loaded or updated chunk; false for a removed chunk.
    pub loaded: bool,
}

/// A level's chunk changes, or a replacement snapshot of all its loaded keys.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ChunkDeltas {
    /// Pass this back to read later changes.
    pub cursor: ChunkDeltaCursor,
    /// True means discard the previous roster and replace it with `changes`, all loaded.
    /// False means update the roster with only the keys listed in `changes`.
    pub full: bool,
    /// Unique chunk positions ordered by x then z, with their current residency.
    pub changes: Vec<ChunkDelta>,
}

/// The status of a loaded chunk that Horizon can expose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ChunkStatus {
    /// A full chunk in a level's live world.
    Full,
}

/// A resident chunk's full status (`ChunkHolder.getFullStatus`), determined by its
/// propagated loading level, not its generation status or simulation level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum FullChunkStatus {
    /// No ticket reaches the chunk at level 33 or below.
    Inaccessible,
    /// The loading level is 33.
    Full,
    /// The loading level is 32.
    BlockTicking,
    /// The loading level is 31 or lower.
    EntityTicking,
}

/// One direct ticket reported by [`ChunkRef::tickets`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ChunkTicket {
    /// The ticket type's name or a mod ticket controller's namespaced id.
    pub kind: String,
    /// The ticket's own level, before propagation. Lower is more active.
    pub level: i32,
}

impl ChunkTicket {
    /// A diagnostic ticket of `kind` with the given base `level`.
    pub fn new(kind: String, level: i32) -> Self {
        Self { kind, level }
    }
}

/// One 16x16x16 section of a chunk as the level holds it, for a mod that serves or stores
/// columns: its blocks and biomes as palettes of canonical text, and its stored light. Made by
/// `ChunkRef::sections` for a loaded chunk and by `LevelRef::saved_chunk_take` for a saved one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct SectionData {
    /// The section's y (block y `y * 16` to `y * 16 + 15`), as `SectionPos` reads it.
    pub y: i32,
    /// How many of the 4096 blocks are not air, cave air or void air (`LevelChunkSection.nonEmptyBlockCount`).
    pub non_empty_blocks: u16,
    /// How many of the 4096 blocks hold a fluid, a waterlogged block's included.
    pub fluid_cells: u16,
    /// The distinct block states of the section as `BlockStateParser.serialize` writes them
    /// (`minecraft:oak_stairs[facing=north,half=bottom]`), in order of first use.
    pub block_palette: Vec<String>,
    /// The 4096 blocks as indexes into `block_palette`, in vanilla's `LevelChunkSection.states` order:
    /// index `(y << 8) | (z << 4) | x`, each 0 to 15 inside the section.
    pub blocks: Vec<u16>,
    /// The distinct biomes of the section (`minecraft:plains`), in order of first use.
    pub biome_palette: Vec<String>,
    /// The 64 biome cells (4x4x4 blocks each) as indexes into `biome_palette`, in index order
    /// `(y << 4) | (z << 2) | x` with each 0 to 3 inside the section.
    pub biomes: Vec<u8>,
    /// The block light, 2048 bytes of 4096 nibbles in the blocks' order (even index in the low
    /// nibble), as `LayerLightSection` stores it. None for a chunk whose light is not computed yet.
    pub block_light: Option<Vec<u8>>,
    /// The sky light, laid out as `block_light`. None as `block_light` is, and in a level
    /// without sky light.
    pub sky_light: Option<Vec<u8>>,
}

/// Where a read of a saved chunk (`LevelRef::read_saved_chunk`) stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SavedChunkState {
    /// Still being read; ask again on a later tick.
    Pending,
    /// Read: `saved_chunk_take` hands over its sections once.
    Ready,
    /// The save holds no finished chunk with light there (never generated, or only partly).
    Missing,
}

/// A request to have a chunk loaded without sending it to anyone, made by
/// [`LevelRef::request_chunk`]. The mod polls [`ChunkRequestTicket::state`] and gives the chunk back
/// with [`ChunkRequestTicket::release`]; a request nobody releases ends with its level. Never saved.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct ChunkRequestTicket {
    pub(crate) level: LevelRef,
    pub(crate) id: u64,
}

impl ChunkRequestTicket {
    /// Construct a handle at the game boundary.
    // hidden: a game-side constructor; mods receive tickets from `request_chunk`
    #[doc(hidden)]
    pub fn new(level: LevelRef, id: u64) -> Self {
        Self { level, id }
    }
    /// The level the requested chunk belongs to.
    pub fn level(self) -> LevelRef {
        self.level
    }
    /// The session-only identity used by the game.
    // hidden: a game-side helper; mods use the handle's methods
    #[doc(hidden)]
    pub fn id(self) -> u64 {
        self.id
    }
}

/// Where a chunk request ([`LevelRef::request_chunk`]) stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ChunkTicketState {
    /// Held, and the chunk is not loaded yet; ask again on a later tick.
    Pending,
    /// The chunk is loaded and held: `ChunkRef`, `chunk_sections` and the heightmap read it.
    Ready,
    /// A request that did not ask for generation, for a chunk the save does not hold as a
    /// finished chunk. Nothing is held; release it anyway.
    Absent,
}

/// A chunk's ticket level (`ChunkLevel`), as the server holds it: how much of
/// the level the chunk is kept alive for. Lower is more active. Horizon keeps
/// no level for a chunk partway through generating, so past `FULL` a chunk is
/// `Unloaded`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ChunkTicketLevel {
    /// A level `ChunkLevel` knows, `FULL_CHUNK_LEVEL` (33) or lower: 31 and
    /// lower is entity ticking (`ENTITY_TICKING_LEVEL`), 32 is block ticking
    /// (`BLOCK_TICKING_LEVEL`) and 33 is loaded without ticking.
    Loaded(u8),
    /// No ticket keeps the chunk loaded.
    Unloaded,
}

impl ChunkTicketLevel {
    /// The `ChunkLevel` number, or `None` for an unloaded chunk.
    pub fn level(self) -> Option<u8> {
        match self {
            Self::Loaded(level) => Some(level),
            Self::Unloaded => None,
        }
    }
}

/// A kind of light (`LightLayer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum LightLayer {
    /// Light from emitting blocks (`BLOCK`).
    Block,
    /// Light from the sky (`SKY`).
    Sky,
}

/// The feature flags a world enables (`FeatureFlagSet`, `LevelReader.enabledFeatures`), each
/// as its id (`minecraft:vanilla`, `minecraft:redstone_experiments`), shared with the world.
/// A world that names none enables `minecraft:vanilla` alone, as vanilla's default does.
/// Getting and reading it allocates nothing.
// no wire: encodes the effective iter() list, which synthesizes minecraft:vanilla for empty backing storage; a structural derive would encode zero flags.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct FeatureFlags(pub(crate) Arc<[String]>);

impl FeatureFlags {
    /// The flags of a world's `enabled_features` list; an empty list is vanilla's default.
    pub fn new(ids: Arc<[String]>) -> Self {
        Self(ids)
    }
    /// `FeatureFlagSet.contains`: whether the flag `flag` (`minecraft:redstone_experiments`, or
    /// `redstone_experiments`) is enabled.
    pub fn contains(&self, flag: &str) -> bool {
        let bare = !flag.contains(':');
        self.iter()
            .any(|id| id == flag || (bare && id.strip_prefix("minecraft:") == Some(flag)))
    }
    /// The enabled flag ids.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        let ids = &self.0;
        ids.iter()
            .map(String::as_str)
            .chain(ids.is_empty().then_some("minecraft:vanilla"))
    }
}

/// The flags as their ids, the form they cross into a wasm mod as.
impl From<&FeatureFlags> for Vec<String> {
    fn from(flags: &FeatureFlags) -> Self {
        flags.0.to_vec()
    }
}

impl From<Vec<String>> for FeatureFlags {
    fn from(ids: Vec<String>) -> Self {
        Self(ids.into())
    }
}

/// What an explosion a mod sets off does to blocks
/// (`Level.ExplosionInteraction`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ExplosionInteraction {
    /// Blocks stay; entities are hurt and pushed (`NONE`).
    None,
    /// Blocks break and drop by the `block_explosion_drop_decay` rule (`BLOCK`).
    #[default]
    Block,
    /// Blocks break and drop by the `mob_explosion_drop_decay` rule when the
    /// source may grief (its `entity_mob_griefing` answer; with no source, the
    /// `mob_griefing` rule), and stay when it may not (`MOB`).
    Mob,
    /// Blocks break and drop by the `tnt_explosion_drop_decay` rule (`TNT`).
    Tnt,
    /// No block breaks; buttons, levers, doors, trapdoors, fence gates, bells
    /// and candles react as to a wind charge's burst (`TRIGGER`).
    Trigger,
}

/// The resistance a blast meets in one cell (`ExplosionDamageCalculator.getBlockExplosionResistance`),
/// as [`LevelRef::explosion_resistance`](crate::LevelRef::explosion_resistance) reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ExplosionResistance {
    /// No answer: the chunk isn't loaded, the level or the source is stale, or the cell holds a
    /// state the game doesn't know.
    Unavailable,
    /// No resistance at all (air with no fluid, or a cell an immune-blocks calculator does not
    /// name): a ray loses only its fixed step there. Not the same as a resistance of 0.
    NoResistance,
    /// This resistance: a ray's step through the cell takes `(r + 0.3) * 0.3` of its power.
    Resists(f32),
}

/// The cells a batched explosion resistance read covers
/// ([`LevelRef::explosion_resistances`](crate::LevelRef::explosion_resistances)), in the order
/// the answers come.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ResistanceCells {
    /// Every cell from `min` to `max`, both included: x fastest, then z, then y
    /// (index `((y - min.y) * dz + (z - min.z)) * dx + (x - min.x)`).
    Box {
        /// The low corner.
        min: [i32; 3],
        /// The high corner, included.
        max: [i32; 3],
    },
    /// Each column `(x, z)` in the order given, from `min_y` up to `max_y`, both included.
    Columns {
        /// The columns, a repeated one read again.
        columns: Vec<(i32, i32)>,
        /// The lowest cell of each column.
        min_y: i32,
        /// The highest cell of each column, included.
        max_y: i32,
    },
}

impl ResistanceCells {
    /// The most cells one batched read covers; a larger one is refused.
    pub const MAX: u64 = 262_144;
}

/// Why a batched explosion resistance read was refused, with nothing read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ResistanceCellsError {
    /// A box whose `max` is below its `min` on some axis, or columns whose `max_y` is below `min_y`.
    Inverted,
    /// More cells than [`ResistanceCells::MAX`]: this many.
    TooMany(u64),
    /// A host without a game.
    NoGame,
}

impl crate::NoBackend for ResistanceCellsError {
    fn no_backend() -> Self {
        Self::NoGame
    }
}

/// Why [`LevelRef::explosion_destroy_blocks`](crate::LevelRef::explosion_destroy_blocks)
/// destroyed nothing, with nothing changed and no hook told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ExplosionDestroyError {
    /// More positions than [`ExplosionDestroyError::MAX_POSITIONS`]: this many.
    TooMany(u64),
    /// A stale level, or one not in place; a stale source or one in another level; a client.
    Unavailable,
    /// A centre or radius that isn't finite, a negative radius, or a radius over 64.
    InvalidBlast,
    /// A host without a game.
    NoGame,
}

impl ExplosionDestroyError {
    /// The most positions one call takes.
    pub const MAX_POSITIONS: u64 = 65_536;
}

impl crate::NoBackend for ExplosionDestroyError {
    fn no_backend() -> Self {
        Self::NoGame
    }
}

/// What made a `tags_updated` notice fire (`TagsUpdatedEvent`'s two subclasses).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum TagsUpdateCause {
    /// `TagsUpdatedEvent.ServerDataLoad`: a server built its data tables.
    ServerDataLoad {
        /// False on a world's first open, true after `/reload`.
        reload: bool,
    },
    /// `TagsUpdatedEvent.ClientPacketReceived`: a client applied the tags its server sent.
    ClientPacketReceived {
        /// The server is the single player window's own.
        integrated_server: bool,
    },
}

impl TagsUpdateCause {
    /// `TagsUpdatedEvent.shouldUpdateStaticData`: whether to update static data, which single
    /// player's two threads share, so that there only the server side updates it.
    pub fn should_update_static_data(self) -> bool {
        !matches!(
            self,
            Self::ClientPacketReceived {
                integrated_server: true
            }
        )
    }
}

/// What made a `data_maps_updated` notice fire (`DataMapsUpdatedEvent.UpdateCause`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum DataMapsUpdateCause {
    /// `SERVER_RELOAD`: the server merged its data maps, on a world's first open or after
    /// `/reload`.
    ServerReload,
    /// `CLIENT_SYNC`: a client applied the data maps its server sent.
    ClientSync,
}

/// The category of an entity's type (`MobCategory`, `EntityType.getCategory`):
/// what natural spawning counts it as. Every kind that isn't a mob is `Misc`,
/// except the ender dragon, a `Monster`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MobCategory {
    /// `MONSTER`.
    Monster,
    /// `CREATURE`.
    Creature,
    /// `AMBIENT`.
    Ambient,
    /// `AXOLOTLS`.
    Axolotls,
    /// `UNDERGROUND_WATER_CREATURE`.
    UndergroundWaterCreature,
    /// `WATER_CREATURE`.
    WaterCreature,
    /// `WATER_AMBIENT`.
    WaterAmbient,
    /// `MISC`.
    Misc,
}

/// How many mobs of each spawning category a level's natural spawning allows
/// (`MobCategory.getMaxInstancesPerChunk`), read and set through
/// `LevelRef::spawn_limits` and `set_spawn_limits`. Each limit counts twice, as
/// vanilla's own does: the level spawns a category only while its count of
/// that category's mobs stays under `limit * spawnable chunks / 289` (one
/// player's 17 by 17 chunks hold the vanilla value), and only in a chunk with
/// a player near it who has fewer than `limit` of them around. A limit of 0
/// stops the category's natural spawning. `MobCategory::Misc` never spawns
/// naturally, so it has no limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: one field per vanilla spawning category; mods build it from `VANILLA`
#[derive(horizon_mod_api_macros::Wire)]
pub struct SpawnLimits {
    /// `MONSTER`: 70 in vanilla.
    pub monster: u32,
    /// `CREATURE`: 10 in vanilla.
    pub creature: u32,
    /// `AMBIENT`: 15 in vanilla.
    pub ambient: u32,
    /// `AXOLOTLS`: 5 in vanilla.
    pub axolotls: u32,
    /// `UNDERGROUND_WATER_CREATURE`: 5 in vanilla.
    pub underground_water_creature: u32,
    /// `WATER_CREATURE`: 5 in vanilla.
    pub water_creature: u32,
    /// `WATER_AMBIENT`: 20 in vanilla.
    pub water_ambient: u32,
}

impl SpawnLimits {
    /// Vanilla's limits, which every level starts with.
    pub const VANILLA: Self = Self {
        monster: 70,
        creature: 10,
        ambient: 15,
        axolotls: 5,
        underground_water_creature: 5,
        water_creature: 5,
        water_ambient: 20,
    };
}

impl Default for SpawnLimits {
    fn default() -> Self {
        Self::VANILLA
    }
}

impl SpawnLimits {
    /// Sets one category's limit and returns true. `MobCategory::Misc` has no limit: it is
    /// refused (false, nothing changes).
    pub fn set(&mut self, category: MobCategory, limit: u32) -> bool {
        let slot = match category {
            MobCategory::Monster => &mut self.monster,
            MobCategory::Creature => &mut self.creature,
            MobCategory::Ambient => &mut self.ambient,
            MobCategory::Axolotls => &mut self.axolotls,
            MobCategory::UndergroundWaterCreature => &mut self.underground_water_creature,
            MobCategory::WaterCreature => &mut self.water_creature,
            MobCategory::WaterAmbient => &mut self.water_ambient,
            MobCategory::Misc => return false,
        };
        *slot = limit;
        true
    }
}

/// Which categories a level's natural spawning (`NaturalSpawner.spawnForChunk`)
/// may spawn at all, read and set through `LevelRef::spawn_flags` and
/// `set_spawn_flags`. A flag only takes away, for its level alone: monsters
/// still need the `spawn_monsters` game rule, and nothing spawns naturally with
/// `spawn_mobs` off. Spawners, patrols, sieges, phantoms, a new chunk's
/// creatures and other custom spawners don't read the flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: one switch for monsters, one for the rest; mods build it with a literal
#[derive(horizon_mod_api_macros::Wire)]
pub struct SpawnFlags {
    /// Whether `MobCategory::Monster` spawns: off acts as the `spawn_monsters`
    /// rule off does (`getFilteredSpawningCategories`' `spawnEnemies`).
    pub monsters: bool,
    /// Whether every other spawning category spawns: creatures, ambient and
    /// water mobs, axolotls. Horizon's own; vanilla has no such switch.
    pub friendlies: bool,
}

impl Default for SpawnFlags {
    /// Both on, as every level starts.
    fn default() -> Self {
        Self {
            monsters: true,
            friendlies: true,
        }
    }
}

/// Why a mob spawns (`EntitySpawnReason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SpawnReason {
    /// `NATURAL`: the level's own spawning each tick.
    Natural,
    /// `CHUNK_GENERATION`: a new chunk's creature packs.
    ChunkGeneration,
    /// `SPAWNER`: a mob spawner block.
    Spawner,
    /// `TRIAL_SPAWNER`: a trial spawner.
    TrialSpawner,
    /// `REINFORCEMENT`: a zombie calling for help.
    Reinforcement,
    /// `PATROL`: a pillager patrol.
    Patrol,
    /// `STRUCTURE`: a structure's own mobs.
    Structure,
    /// `EVENT`: a world event, such as a village siege.
    Event,
    /// `COMMAND`: `/summon`.
    Command,
    /// `SPAWN_ITEM_USE`: a spawn egg.
    SpawnItemUse,
    /// `MOB_SUMMONED`: a mob that summons another (an evoker's vexes).
    MobSummoned,
    /// `CONVERSION`: a mob that became another.
    Conversion,
    /// `BREEDING`: a baby.
    Breeding,
    /// `TRIGGERED`: a block or item set it off (a sculk shrieker's warden).
    Triggered,
    /// `JOCKEY`: a rider spawned on a mount.
    Jockey,
    /// `DISPENSER`: a dispenser fired a spawn egg.
    Dispenser,
    /// `BUCKET`: a bucketed mob released.
    Bucket,
    /// `LOAD`: loaded from saved data.
    Load,
    /// `DIMENSION_TRAVEL`: a mob that crossed a portal.
    DimensionTravel,
}

/// How [`LevelRef::spawn_entity`](crate::LevelRef) makes a new entity: what it starts with and
/// which family of entity it is. Start from [`EntitySpawn::new`] and set the fields wanted.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct EntitySpawn {
    /// `Entity.setDeltaMovement` before it moves: blocks per tick. Zero by default.
    pub velocity: [f64; 3],
    /// Yaw and pitch in degrees (`setYRot`, `setXRot`); `None` keeps the rotation the entity
    /// type gives a new entity of its own (a mob's random yaw, a general entity's 0 and 0).
    pub rotation: Option<[f32; 2]>,
    /// The entity it belongs to, for the families that keep one. No family Horizon spawns
    /// this way keeps one yet, so a spawn that names an owner answers `None`.
    pub owner: Option<EntityRef>,
    /// The family of entity, with what only that family needs.
    pub body: SpawnBody,
}

impl EntitySpawn {
    /// A spawn of `body` at rest: no velocity, the type's own rotation, no owner.
    pub fn new(body: SpawnBody) -> Self {
        Self {
            velocity: [0.0; 3],
            rotation: None,
            owner: None,
            body,
        }
    }
}

/// The family of entity an [`EntitySpawn`] makes. A kind of another family answers `None`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SpawnBody {
    /// A thrown item projectile (a snowball, an egg) carrying `item`. Horizon does not make
    /// these through `spawn_entity` yet: such a spawn answers `None` with nothing spawned.
    Thrown {
        /// The item it carries and shows.
        item: ItemStack,
    },
    /// A mob, made as `EntityType.spawn` makes one with `reason` (`LevelRef::spawn_mob`).
    Living {
        /// Why it spawns: what `finalize_spawn` is told.
        reason: SpawnReason,
    },
    /// A general entity type a mod declared (`Registrar::declare_general_entity`). It starts
    /// with no payload bytes; its own state goes into attachments on the returned handle.
    General,
}

/// The local difficulty at a spawn (`DifficultyInstance`): what `finalize_spawn` reads and
/// may change before the mob is finalized.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct Difficulty {
    /// `Difficulty.getId`: 0 peaceful, 1 easy, 2 normal, 3 hard. A larger value is taken as 3.
    pub base: u8,
    /// `DifficultyInstance.getEffectiveDifficulty`: the base scaled by world age, the chunk's
    /// inhabited time and the moon.
    pub effective: f32,
}

impl Difficulty {
    /// A difficulty of `base` and `effective`.
    pub fn new(base: u8, effective: f32) -> Self {
        Self { base, effective }
    }
    /// `DifficultyInstance.getSpecialMultiplier`: 0 below an effective difficulty of 2, 1
    /// above 4, and rising in a straight line between them. Mobs read it for their chance to
    /// pick up loot, a zombie's reinforcements and a skeleton's enchanted bow.
    pub fn special_multiplier(&self) -> f32 {
        if self.effective < 2.0 {
            0.0
        } else if self.effective > 4.0 {
            1.0
        } else {
            (self.effective - 2.0) / 2.0
        }
    }
}

/// What spawned a mob, where `EntitySpawnReason` alone does not say (`FinalizeSpawnEvent.getSpawner`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SpawnSource {
    /// A spawner or trial spawner block at this position.
    Block(BlockPos),
}

/// The spawner block that asked for a spawn check (`MobSpawnEvent.PositionCheck.getSpawner`):
/// what `mob_spawn_placement_check` and `mob_spawn_position_check` get when a block spawns the
/// mob. Natural spawning, chunk generation, patrols, sieges, reinforcements and a spawner
/// minecart have none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum Spawner {
    /// A monster spawner block (`SpawnerBlockEntity`).
    Block {
        /// Where the block is.
        pos: BlockPos,
    },
    /// A trial spawner block (`TrialSpawnerBlockEntity`).
    Trial {
        /// Where the block is.
        pos: BlockPos,
    },
}

/// The monster spawner whose activity `spawner_active` asks about (`BaseSpawner.isNearPlayer`):
/// `Block` for a monster spawner block, `Minecart` for a spawner minecart. Its own type, not
/// [`Spawner`]: `Spawner` is what the spawn checks are told, and a variant added there would
/// change its wire layout for every mod built before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ActiveSpawner {
    /// A monster spawner block (`SpawnerBlockEntity`).
    Block {
        /// Where the block is.
        pos: BlockPos,
    },
    /// A spawner minecart (`MinecartSpawner`).
    Minecart {
        /// The minecart entity.
        entity: EntityRef,
    },
}

/// What a mod answers a spawn check (`MobSpawnEvent.PositionCheck.Result` and
/// `MobSpawnEvent.SpawnPlacementCheck.Result`, one type for both).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SpawnCheck {
    /// `SUCCEED`: the check passes.
    Succeed,
    /// `DEFAULT`: vanilla's own answer stands.
    #[default]
    Default,
    /// `FAIL`: the check fails.
    Fail,
}

/// Where a mod entity type stands to spawn (`SpawnPlacementType`):
/// `SpawnPlacements.isSpawnPositionOk`'s first check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SpawnPlacementType {
    /// `ON_GROUND`: a block that is valid to spawn on below, free room at the feet and the head.
    OnGround,
    /// `IN_WATER`: a water block, with no redstone conductor above.
    InWater,
    /// `IN_LAVA`: a lava block.
    InLava,
    /// `NO_RESTRICTIONS`: anywhere.
    NoRestrictions,
}

/// How bright a spot a mod entity type needs to spawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SpawnLight {
    /// Any light level.
    Any,
    /// Dark enough for a monster (`Monster.isDarkEnoughToSpawn`: sky light, block light
    /// and the dimension's monster light test, which draw from the level's random).
    Dark,
    /// Bright enough for an animal (`Animal.isBrightEnoughToSpawn`: light above 8).
    Bright,
}

/// A mod entity type's spawn rule, declared with
/// [`Registrar::declare_spawn_placement`](SpawnPlacementsRegistrar::declare_spawn_placement):
/// the arguments of NeoForge's `RegisterSpawnPlacementsEvent.register` as data, so one
/// rule serves native and wasm mods. Every field must hold for a spawn to pass; a trial
/// spawner ignores `light`, as for vanilla types.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: a mod builds it with a literal; the game reads it
#[derive(horizon_mod_api_macros::Wire)]
pub struct SpawnPlacementRule {
    /// Where the type stands (`SpawnPlacementType`).
    pub placement: SpawnPlacementType,
    /// The heightmap natural spawning and chunk generation find the surface with.
    pub heightmap: Heightmap,
    /// A block tag (`minecraft:animals_spawnable_on`, no `#`) the block below must be in.
    pub spawnable_on: Option<String>,
    /// How bright the spot must be.
    pub light: SpawnLight,
    /// A biome tag (no `#`) the spot's biome must be in.
    pub biome_tag: Option<String>,
}

/// Why a spawn placement declaration was refused
/// ([`Registrar::declare_spawn_placement`](SpawnPlacementsRegistrar::declare_spawn_placement)).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SpawnPlacementError {
    /// The entity type's id is invalid, empty, or in a namespace the declaring
    /// mod does not own.
    InvalidId,
    /// A tag is not a namespaced tag name (write it without `#`).
    InvalidTag,
    /// Another declaration already covers the entity type.
    Duplicate,
}

/// What a mod answers a despawn check (`MobDespawnEvent.Result`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum Despawn {
    /// `ALLOW`: the mob despawns now.
    Allow,
    /// `DEFAULT`: vanilla's `Mob.checkDespawn` decides.
    #[default]
    Default,
    /// `DENY`: the mob does not despawn.
    Deny,
}

/// Block shape used by a level ray.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum ClipBlock {
    /// Collider.
    Collider,
    /// Outline.
    Outline,
    /// Visual.
    #[wire(since = 3)]
    Visual,
}

/// Fluid mode for a level ray (`ClipContext.Fluid`).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum ClipFluid {
    /// Ignore all fluids (`ClipContext.Fluid.NONE`).
    None,
    /// Match only source fluids (`FluidState.isSource`, `ClipContext.Fluid.SOURCE_ONLY`),
    /// including waterlogged blocks.
    #[wire(since = 3)]
    SourceOnly,
    /// Match any non-empty fluid (`!FluidState.isEmpty`, `ClipContext.Fluid.ANY`),
    /// including waterlogged blocks.
    #[wire(since = 3)]
    Any,
    /// Match fluids in the `minecraft:water` fluid tag (`FluidState.is(FluidTags.WATER)`,
    /// `ClipContext.Fluid.WATER`), including tagged mod fluids and waterlogged blocks.
    #[wire(since = 3)]
    Water,
}

/// Result of a block ray, including the vanilla miss result.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClipHit {
    /// Whether the ray hit nothing; the other fields are then the vanilla miss values.
    pub miss: bool,
    /// The hit block's position.
    pub block: [i32; 3],
    /// The face the ray entered.
    pub face: BlockFace,
    /// The exact hit point in blocks.
    pub location: [f64; 3],
    /// Whether the ray started inside the block.
    pub inside: bool,
    /// Whether the hit is the world border.
    pub world_border: bool,
}

/// The world's respawn data (`LevelData.RespawnData`): where a player without a spawn point of
/// their own appears, and facing which way. Horizon keeps it in the Overworld.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct RespawnData {
    /// The spawn block.
    pub pos: [i32; 3],
    /// The yaw in degrees, -180 to 180 (`Mth.wrapDegrees`).
    pub yaw: f32,
    /// The pitch in degrees, -90 to 90.
    pub pitch: f32,
}

/// A map's saved data (`MapItemSavedData`) as it stands: where it is, how far it reaches and
/// its pixels. The markers (players, banners, frames) are not part of it.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct MapState {
    /// The centre block `[x, z]`.
    pub center: [i32; 2],
    /// A map pixel is `1 << scale` blocks, 0 to 4.
    pub scale: u8,
    /// The dimension it shows, `minecraft:overworld`.
    pub dimension: String,
    /// A locked map (a cartography table's glass pane) no longer reveals the world.
    pub locked: bool,
    /// Whether it shows its holders' markers.
    pub tracking: bool,
    /// Whether it shows them however far away they are.
    pub unlimited: bool,
    /// 128 by 128 packed map pixels, row by row (`x + z * 128`): bits 2..7 index the
    /// 62-entry base palette and bits 0..1 are the shade (0 to 3). Packed pixel 0 is
    /// transparent; `BlockStates::map_color_rgba` decodes a pixel to shaded RGBA bytes.
    pub colors: Vec<u8>,
}

/// One entity a level ray passes through (`LevelRef::ray_trace_entities`): what
/// `ProjectileUtil.getEntityHitResult` tests for each candidate.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct EntityRayHit {
    /// The entity hit, a handle of the level the ray ran in.
    pub entity: EntityRef,
    /// Where the ray enters the entity's box, grown by the ray's margin, in blocks.
    pub location: [f64; 3],
    /// How far `location` is from the ray's start, in blocks.
    pub distance: f64,
}

/// Non-paused authoritative server ticks since open (not game or frame time).
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct TickId(pub(crate) u64);

impl TickId {
    /// Create a tick ID for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(n: u64) -> Self {
        Self(n)
    }
    /// Read the tick number.
    pub fn get(self) -> u64 {
        self.0
    }
}

/// The world phases (`world_lifecycle`'s `phase`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// The phase names are the hook log's stable vocabulary (the Debug text
/// the mixins write); keep them despite the shared prefix.
#[allow(clippy::enum_variant_names)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum WorldPhase {
    /// The open failed; `error_text` is the engine's own error text.
    WorldOpenFailed,
    /// World close final.
    WorldCloseFinal,
    /// The server loop or final save failed; `error_text` carries the error.
    WorldCloseFailed,
}

/// The tick phases carry whether the world runs, including frozen steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ServerTickPhase {
    /// The server tick is about to begin.
    ServerTickStart {
        /// False for a frozen step, when the world does not advance.
        world_running: bool,
    },
    /// The server tick has finished.
    ServerTickEnd {
        /// False for a frozen step, when the world does not advance.
        world_running: bool,
    },
}

/// Context for every world lifecycle phase.
/// `authority` is the server role. LocalAuthoritative and RemoteClient never
/// fire. `epoch` identifies the open attempt, including failed opens;
/// the same epoch identifies its ready, final-close, or failed-close event.
/// `tick` counts non-paused server ticks since the world opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LifecycleContext {
    /// The server role that fired the phase.
    pub authority: Authority,
    /// Identifies the open attempt this phase belongs to.
    pub epoch: WorldEpoch,
    /// Non-paused server ticks since the world opened.
    pub tick: TickId,
}

// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// The player responsible for a game rule change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
pub struct GameRuleActor<'a> {
    /// Player UUID.
    pub uuid: u128,
    /// Server entity ID.
    pub entity_id: i32,
    /// Player name.
    pub name: &'a str,
}

/// How a criterion's advancement progress changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ProgressType {
    /// Grant.
    Grant,
    /// Revoke.
    Revoke,
}

/// A block state's sounds (`BlockState.getSoundType()`, vanilla's `SoundType`): the sound
/// events, as `LevelRef::play_sound` names them, and the volume and pitch they play at.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct BlockSoundType {
    /// `SoundType.getVolume`.
    pub volume: f32,
    /// `SoundType.getPitch`.
    pub pitch: f32,
    /// `getBreakSound`: the block broken.
    pub break_sound: std::sync::Arc<str>,
    /// `getStepSound`: walked on.
    pub step: std::sync::Arc<str>,
    /// `getPlaceSound`: placed.
    pub place: std::sync::Arc<str>,
    /// `getHitSound`: hit while being mined.
    pub hit: std::sync::Arc<str>,
    /// `getFallSound`: landed on.
    pub fall: std::sync::Arc<str>,
}

/// Why a block's sound type is read (`BlockPart::sound_type`): which of its sounds the game is
/// about to play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BlockSoundCause {
    /// An entity steps on it (`Entity.playStepSound`): the step sound at volume × 0.15.
    Step,
    /// A living entity lands on it hard enough to be hurt (`LivingEntity.playBlockFallSound`):
    /// the fall sound at volume × 0.5, pitch × 0.75.
    Fall,
    /// It is placed (`BlockItem.place`): the place sound at `(volume + 1) / 2`, pitch × 0.8.
    Place,
    /// It is broken (level event 2001): the break sound at `(volume + 1) / 2`, pitch × 0.8.
    Break,
    /// A sniffer digs it (`Sniffer.emitDiggingParticles`): the hit sound at a fixed volume 0.5
    /// and pitch 0.5, whatever the answer's volume and pitch.
    Dig,
}

/// A vector of doubles, as vanilla's `Vec3`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
// exhaustive: a vector is its three components, as vanilla's `Vec3`
#[derive(horizon_mod_api_macros::Wire)]
pub struct Vec3 {
    /// East (+) and west (-).
    pub x: f64,
    /// Up (+) and down (-).
    pub y: f64,
    /// South (+) and north (-).
    pub z: f64,
}

impl Vec3 {
    /// The zero vector (`Vec3.ZERO`).
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0);
    /// New.
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
}

impl From<glam::DVec3> for Vec3 {
    fn from(v: glam::DVec3) -> Self {
        Self::new(v.x, v.y, v.z)
    }
}

impl From<Vec3> for glam::DVec3 {
    fn from(v: Vec3) -> Self {
        Self::new(v.x, v.y, v.z)
    }
}

impl LevelSide<'_> {
    pub(crate) fn reborrow(&mut self) -> LevelSide<'_> {
        match self {
            Self::Server(host) => LevelSide::Server(*host),
            Self::Client(host) => LevelSide::Client(*host),
        }
    }
}

/// NeoForge's `TriState`: force a part of an action off or on, or leave it
/// to vanilla.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum TriState {
    /// Deny.
    False,
    #[default]
    /// Leave the game's own answer.
    Default,
    /// Allow.
    True,
}

impl TriState {
    /// Whether the part runs, `vanilla` deciding for `Default`.
    pub fn or(self, vanilla: bool) -> bool {
        match self {
            Self::False => false,
            Self::Default => vanilla,
            Self::True => true,
        }
    }
}

pub use super::level_host::LevelHost;

/// An entity's read-only motion and posture during a block's `step_on` or `entity_inside`.
/// These are the entity's own values, not the endpoints of a block-intersection segment.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct SweptEntity {
    /// Current world position in blocks (`Entity.position`).
    pub position: [f64; 3],
    /// World position at the start of this tick (`xOld`, `yOld`, `zOld`).
    pub previous_position: [f64; 3],
    /// Current velocity in blocks per tick (`Entity.getDeltaMovement`).
    pub velocity: [f64; 3],
    /// Crouching pose (`Entity.isCrouching`).
    pub crouching: bool,
    /// Sneak flag (`Entity.isShiftKeyDown`), which need not match the pose.
    pub shift_key_down: bool,
    /// Distance accumulated by the current fall, in blocks.
    pub fall_distance: f64,
    /// Whether the swept entity is a living entity, including a player.
    pub living: bool,
}

impl SweptEntity {
    // hidden: the engine builds this snapshot from the entity it is ticking.
    #[doc(hidden)]
    pub fn new(
        position: horizon_core::geometry::Vec3,
        previous_position: horizon_core::geometry::Vec3,
        velocity: horizon_core::geometry::Vec3,
        crouching: bool,
        shift_key_down: bool,
        fall_distance: f64,
        living: bool,
    ) -> Self {
        let xyz = |v: horizon_core::geometry::Vec3| [v.x, v.y, v.z];
        Self {
            position: xyz(position),
            previous_position: xyz(previous_position),
            velocity: xyz(velocity),
            crouching,
            shift_key_down,
            fall_distance,
            living,
        }
    }
}

/// An entity's read-only state during `living_incoming_damage`: the hurt entity, as it stood when
/// the hit reached the hook. A snapshot like [`SweptEntity`], because the entity is in
/// the middle of its own tick and its reads cannot be reached through a handle.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct HitEntity {
    /// Its entity id (the id the event carries).
    pub id: i32,
    /// Current world position in blocks (`Entity.position`).
    pub position: [f64; 3],
    /// Health (`LivingEntity.getHealth`).
    pub health: f32,
    /// Maximum health (`LivingEntity.getMaxHealth`).
    pub max_health: f32,
    /// Absorption hearts (`LivingEntity.getAbsorptionAmount`), which take a hit before
    /// health does.
    pub absorption: f32,
    /// Alive (`LivingEntity.isAlive`): false for a dying entity mid death animation.
    pub alive: bool,
}

impl HitEntity {
    // hidden: the engine builds this snapshot from the entity its hit is about.
    #[doc(hidden)]
    pub fn new(
        id: i32,
        position: horizon_core::geometry::Vec3,
        health: f32,
        max_health: f32,
        absorption: f32,
        alive: bool,
    ) -> Self {
        Self {
            id,
            position: [position.x, position.y, position.z],
            health,
            max_health,
            absorption,
            alive,
        }
    }
}

/// Access vanilla's `Level.random`, so draws come in vanilla's order.
pub trait LevelRandomHost: LevelHost {
    // hidden: native dispatch bridge for damage callbacks; mods use `level.hit()`.
    #[doc(hidden)]
    fn hit_host(&self) -> Option<&dyn HitHost> {
        None
    }
    // hidden: native dispatch bridge for damage callbacks; mods use `level.hit_mut()`.
    #[doc(hidden)]
    fn hit_host_mut(&mut self) -> Option<&mut dyn HitHost> {
        None
    }
    /// Whether this is a client's prediction level. Each side has its own
    /// random stream; only a server owns attachments and exposes the level
    /// random stream.
    fn is_client_side(&self) -> bool {
        unimplemented!("LevelRandomHost::is_client_side")
    }
    /// The exact entity named by the current `entity_inside` callback. Returns
    /// `None` on a level host outside that callback. This read does not change
    /// the entity or add any writes to the effect collector.
    fn swept_entity(&self) -> Option<SweptEntity> {
        None
    }
    /// The hurt entity of the running `living_incoming_damage`, as a read-only snapshot of
    /// [`HitEntity`]: its id, position, health and maximum health, absorption and whether it is
    /// alive, as they were when the hit reached the hook. The entity is in the middle of its own
    /// tick, so the hook cannot hand out a handle to it. Read it to decide the hit from the
    /// victim's own state, for example to scale damage by its health fraction. `None` in every
    /// other hook, the other damage hooks (`living_damage_pre`, `living_damage_post`,
    /// `living_knockback` and the rest) included.
    fn hit_entity(&self) -> Option<HitEntity> {
        None
    }
    /// The holders' server-owned attachments; `TYPE.get(host, holder)` reads one through it.
    fn attachments(&mut self) -> &mut dyn AttachmentStore {
        unimplemented!("LevelRandomHost::attachments")
    }
    /// A copy of this side's level random, if available. Draw with `with_random`,
    /// which stores it back.
    fn random(&mut self) -> Option<LegacyRandom> {
        unimplemented!("LevelRandomHost::random")
    }
    /// Replace this side's level random after drawing from it. False if unavailable.
    fn set_random(&mut self, _random: LegacyRandom) -> bool {
        unimplemented!("LevelRandomHost::set_random")
    }
}

impl dyn LevelRandomHost + '_ {
    /// Live hit views during native damage callbacks. Unavailable on guest hosts.
    pub fn hit(&self) -> Option<&dyn HitHost> {
        self.hit_host()
    }
    /// [`Self::hit`] with its writes, during `living_incoming_damage`, `living_shield_block`,
    /// `living_damage_pre` and `living_damage_post` on a server. `None` in every other hook and
    /// on guest hosts.
    pub fn hit_mut(&mut self) -> Option<&mut dyn HitHost> {
        self.hit_host_mut()
    }
}

/// Which party of a hit a [`LivingView`] reads.
// hidden: internal selector between `HitHost::victim` and `HitHost::causing`.
// no wire: native-only internal selector behind LivingView.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: internal hidden two-party selector (victim or causing)
pub enum LivingParty {
    Victim,
    Causing,
}

/// Read-only live reads behind [`LivingView`], implemented by the hit's level host.
// hidden: native-only backing trait for `LivingView`; mods call `LivingView` methods directly.
#[doc(hidden)]
pub trait LivingReads {
    fn living_view_entity(&self, party: LivingParty) -> crate::EntityRef;
    fn living_view_id(&self, party: LivingParty) -> u32;
    fn living_view_kind(&self, party: LivingParty) -> Option<crate::EntityTypeKey>;
    fn living_view_holder(&self, party: LivingParty) -> crate::Holder;
    fn living_view_health(&self, party: LivingParty) -> Option<f32>;
    fn living_view_absorption(&self, party: LivingParty) -> Option<f32>;
    fn living_view_max_health(&self, party: LivingParty) -> Option<f32>;
    fn living_view_effect(
        &self,
        party: LivingParty,
        effect: crate::EffectKey,
    ) -> Option<crate::ActiveEffect>;
    fn living_view_effects(&self, party: LivingParty) -> Option<Vec<crate::ActiveEffect>>;
    fn living_view_potion_affected(&self, party: LivingParty, effect: crate::EffectKey) -> bool;
    fn living_view_attribute_value(&self, party: LivingParty, id: &str) -> Option<f64>;
    fn living_view_with_hand_item(
        &self,
        party: LivingParty,
        hand: crate::Hand,
        read: &mut dyn FnMut(Option<&crate::ItemStack>),
    );
    fn living_view_no_ai(&self, party: LivingParty) -> Option<bool>;
}

/// A read-only view over a live living entity lent by a damage hook ([`HitHost::victim`],
/// [`HitHost::causing`]). Holds no copy: every read dereferences the entity's live storage, and
/// `&self` everywhere guarantees nothing mutates it while the view exists.
// no wire: native-only borrowed live view over a hit's entity storage.
#[derive(Clone, Copy)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct LivingView<'a> {
    reads: &'a dyn LivingReads,
    party: LivingParty,
}

/// Read-only live view of a living entity, lent to heal and motion hooks
/// (`living_heal`, `living_jump_power`, `living_speed`, `living_flying_speed`).
///
/// Every method reads directly from the entity's live storage without copying
/// or mutating it. Available to both native and WebAssembly mods.
///
/// On the server's replay of a player's movement, health and absorption are those of when the
/// replay began, so motion listeners should not depend on them.
pub trait LivingEntityView {
    /// The entity's network id (`Entity.getId`).
    fn id(&self) -> u32;
    /// The entity's type key (`Entity.getType`), when its registry id is known.
    fn kind(&self) -> Option<crate::EntityTypeKey>;
    /// The entity's current health (`LivingEntity.getHealth`).
    fn health(&self) -> Option<f32>;
    /// The entity's absorption amount (`LivingEntity.getAbsorptionAmount`).
    fn absorption(&self) -> Option<f32>;
    /// The entity's maximum health (`LivingEntity.getMaxHealth`).
    fn max_health(&self) -> Option<f32>;
    /// The entity's instance of `effect` (`LivingEntity.getEffect`).
    fn effect(&self, effect: crate::EffectKey) -> Option<crate::ActiveEffect>;
    /// All active effects on the entity (`LivingEntity.getActiveEffects`).
    fn effects(&self) -> Option<Vec<crate::ActiveEffect>>;
    /// Whether the entity currently has `effect` (`LivingEntity.hasEffect`).
    fn potion_affected(&self, effect: crate::EffectKey) -> bool;
    /// Effective computed value of attribute `id` (`LivingEntity.getAttributeValue`).
    fn attribute_value(&self, id: &str) -> Option<f64>;
    /// Base value of attribute `id` (`LivingEntity.getAttributeBaseValue`).
    fn attribute_base_value(&self, id: &str) -> Option<f64>;
    /// Whether a mob's AI is disabled (`Mob.isNoAi`); `None` for non-mobs.
    fn no_ai(&self) -> Option<bool>;
}

impl<'a> LivingView<'a> {
    /// Construct a view for the game's hit host.
    // hidden: a game-side helper, not part of the mod surface.
    #[doc(hidden)]
    pub fn new(reads: &'a dyn LivingReads, party: LivingParty) -> Self {
        Self { reads, party }
    }
    /// The viewed entity's [`EntityRef`], mirroring [`LivingRef::entity`].
    pub fn entity(&self) -> crate::EntityRef {
        self.reads.living_view_entity(self.party)
    }
    /// The viewed entity's network id, mirroring [`LivingRef::id`] (`Entity.getId`).
    pub fn id(&self) -> u32 {
        self.reads.living_view_id(self.party)
    }
    /// The viewed entity's type key, mirroring [`EntityRef::kind`] (`Entity.getType`).
    pub fn kind(&self) -> Option<crate::EntityTypeKey> {
        self.reads.living_view_kind(self.party)
    }
    /// The attachment [`Holder`] for this entity (`Holder::Entity(id)` or `Holder::Player(uuid)`
    /// for the acting player), readable read-only through the hit's host.
    pub fn holder(&self) -> crate::Holder {
        self.reads.living_view_holder(self.party)
    }
    /// The entity's current health, mirroring [`LivingRef::health`] (`LivingEntity.getHealth`).
    pub fn health(&self) -> Option<f32> {
        self.reads.living_view_health(self.party)
    }
    /// The entity's absorption amount, mirroring [`LivingRef::absorption`]
    /// (`LivingEntity.getAbsorptionAmount`).
    pub fn absorption(&self) -> Option<f32> {
        self.reads.living_view_absorption(self.party)
    }
    /// The entity's maximum health, mirroring [`LivingRef::max_health`]
    /// (`LivingEntity.getMaxHealth`).
    pub fn max_health(&self) -> Option<f32> {
        self.reads.living_view_max_health(self.party)
    }
    /// The entity's instance of `effect`, mirroring [`LivingRef::effect`]
    /// (`LivingEntity.getEffect`).
    pub fn effect(&self, effect: crate::EffectKey) -> Option<crate::ActiveEffect> {
        self.reads.living_view_effect(self.party, effect)
    }
    /// The entity's active effects, mirroring [`LivingRef::effects`]
    /// (`LivingEntity.getActiveEffects`).
    pub fn effects(&self) -> Option<Vec<crate::ActiveEffect>> {
        self.reads.living_view_effects(self.party)
    }
    /// Whether the entity has `effect`, mirroring [`LivingRef::potion_affected`]
    /// (`LivingEntity.hasEffect`).
    pub fn potion_affected(&self, effect: crate::EffectKey) -> bool {
        self.reads.living_view_potion_affected(self.party, effect)
    }
    /// The effective value of attribute `id`, mirroring [`LivingRef::attribute_value`]
    /// (`LivingEntity.getAttributeValue`).
    pub fn attribute_value(&self, id: &str) -> Option<f64> {
        self.reads.living_view_attribute_value(self.party, id)
    }
    /// Inspect the stack in `hand` without mutating it, mirroring [`LivingRef::hand_item`]
    /// (`LivingEntity.getItemInHand`).
    pub fn with_hand_item<R>(
        &self,
        hand: crate::Hand,
        read: impl FnOnce(Option<&crate::ItemStack>) -> R,
    ) -> R {
        let mut read = Some(read);
        let mut out = None;
        self.reads
            .living_view_with_hand_item(self.party, hand, &mut |stack| {
                if let Some(f) = read.take() {
                    out = Some(f(stack));
                }
            });
        match out {
            Some(value) => value,
            None => (read.expect("living_view_with_hand_item called closure"))(None),
        }
    }
    /// Whether a mob's AI is disabled, mirroring [`MobRef::no_ai`] (`Mob.isNoAi`).
    /// `None` for non-mobs.
    pub fn no_ai(&self) -> Option<bool> {
        self.reads.living_view_no_ai(self.party)
    }
}

/// The level a damage hit lands in, lending read-only live views of the victim and causing entity
/// ([`HitHost::victim`], [`HitHost::causing`]) and read-only access to their attachments. Through
/// `level.hit_mut()` it also queues writes for the hit ([`HitHost::entity_push`]).
pub trait HitHost: LevelRandomHost {
    /// A read-only live view of the entity the hit lands on (`LivingIncomingDamageEvent.getEntity`).
    ///
    /// Not on wasm: borrows live entity storage directly for native damage listeners.
    fn victim(&self) -> Option<LivingView<'_>> {
        None
    }
    /// A read-only live view of the entity that caused the hit (`DamageSource.getEntity`),
    /// when the source names a causing entity whose live body is lent to the hit.
    ///
    /// Not on wasm: borrows live entity storage directly for native damage listeners.
    fn causing(&self) -> Option<LivingView<'_>> {
        None
    }
    /// Add `delta` to `entity`'s velocity, as `EntityRef::push` does (`Entity.push`).
    ///
    /// The bodies are borrowed while the hook runs, so this and the other writes here are
    /// queued, and they are kept when the hook cancels the hit. The hurt entity's own velocity
    /// and invulnerable time change when the hook returns, before the hit goes on and pushes it.
    /// Everything else is done once the hit is over, in call order, with the hit's other
    /// effects on the game. True means queued: a write to an entity that is gone by then, or that
    /// the matching handle method refuses, does nothing. False for a stale handle and for a value
    /// that is not finite.
    fn entity_push(&mut self, _entity: crate::EntityRef, _delta: [f64; 3]) -> bool {
        false
    }
    /// Replace `entity`'s velocity (`Entity.setDeltaMovement`). A player's client is told, as
    /// after `ServerPlayer.hurtMarked`. Queued like [`Self::entity_push`].
    fn entity_set_velocity(&mut self, _entity: crate::EntityRef, _velocity: [f64; 3]) -> bool {
        false
    }
    /// Set `entity`'s invulnerable time, as `EntityRef::set_invulnerable_time` does. Queued like
    /// [`Self::entity_push`].
    fn entity_set_invulnerable_time(&mut self, _entity: crate::EntityRef, _ticks: i32) -> bool {
        false
    }
    /// Give `living` an effect, as `LivingRef::add_effect` does (`LivingEntity.addEffect`).
    /// Queued like [`Self::entity_push`]; false for a duration below -1.
    fn living_add_effect(
        &mut self,
        _living: crate::LivingRef,
        _effect: &crate::ActiveEffect,
    ) -> bool {
        false
    }
    /// Take an effect from `living`, as `LivingRef::remove_effect` does
    /// (`LivingEntity.removeEffect`). Queued like [`Self::entity_push`].
    fn living_remove_effect(
        &mut self,
        _living: crate::LivingRef,
        _effect: crate::EffectKey,
    ) -> bool {
        false
    }
    /// Play a sound in the hit's level, as `LevelRef::play_sound` does. Queued like
    /// [`Self::entity_push`]; false for a name, a volume or a pitch the network cannot carry.
    fn level_play_sound(
        &mut self,
        _sound: &str,
        _at: [f64; 3],
        _source: crate::SoundSource,
        _volume: f32,
        _pitch: f32,
    ) -> bool {
        false
    }
    /// Send particles in the hit's level, as `LevelRef::send_particles` does. Queued like
    /// [`Self::entity_push`]; false for options that do not resolve.
    fn level_send_particles(
        &mut self,
        _options: &crate::ParticleOptions,
        _state: Option<crate::BlockState>,
        _at: [f64; 3],
        _spread: [f64; 3],
        _speed: f64,
        _count: i32,
    ) -> bool {
        false
    }
}

/// A `LevelReader` with vanilla's `ScheduledTickAccess`. Shape updates cannot write blocks.
pub trait LevelTicksHost: LevelHost {
    /// The current game tick of the level, as in `Level.getGameTime`.
    /// Available during native callbacks that receive a tick-capable host,
    /// including scheduled block ticks. Returns `None` if the host has no clock.
    fn game_time(&self) -> Option<i64> {
        None
    }

    /// Schedule a block tick through `native_schedule_block_tick`.
    fn schedule_block_tick(&mut self, _pos: [i32; 3], _block: BlockKey, _delay: i32) -> bool {
        unimplemented!("LevelTicksHost::schedule_block_tick")
    }
    /// Schedule a fluid tick through `native_schedule_fluid_tick`.
    fn schedule_fluid_tick(&mut self, _pos: [i32; 3], _fluid: &str, _delay: i32) -> bool {
        unimplemented!("LevelTicksHost::schedule_fluid_tick")
    }
    /// How strongly the block at `pos` powers its neighbour on the `direction` side, power it
    /// conducts included (`SignalGetter.getSignal(pos, direction)`), 0 to 15: the game's own
    /// read, mods' `block_signal` and `should_check_weak_power` parts included, as
    /// `LevelRef::signal` reads it. It writes nothing and draws nothing, so it leaves the
    /// write it is read in as it was.
    fn signal(&self, _pos: [i32; 3], _direction: Direction) -> i32 {
        unimplemented!("LevelTicksHost::signal")
    }
    /// The strong power alone that the block at `pos` gives that way
    /// (`SignalGetter.getDirectSignal(pos, direction)`), 0 to 15.
    fn direct_signal(&self, _pos: [i32; 3], _direction: Direction) -> i32 {
        unimplemented!("LevelTicksHost::direct_signal")
    }
    /// The strongest strong power reaching the block at `pos` (`SignalGetter.getDirectSignalTo`).
    fn direct_signal_to(&self, _pos: [i32; 3]) -> i32 {
        unimplemented!("LevelTicksHost::direct_signal_to")
    }
    /// The strongest power reaching the block at `pos` (`SignalGetter.getBestNeighborSignal`).
    fn best_neighbor_signal(&self, _pos: [i32; 3]) -> i32 {
        unimplemented!("LevelTicksHost::best_neighbor_signal")
    }
    /// Whether any neighbour powers the block at `pos` (`SignalGetter.hasNeighborSignal`),
    /// asking no side past the first that does.
    fn has_neighbor_signal(&self, _pos: [i32; 3]) -> bool {
        unimplemented!("LevelTicksHost::has_neighbor_signal")
    }
}

/// Mutable level services, like vanilla's `ServerLevel`.
pub trait LevelWriteHost: LevelTicksHost + LevelRandomHost {
    /// Replace the block at `pos` with `state` through `Level.setBlock(pos, state, flags)`, as
    /// `LevelRef::set_block` does: the old block's block entity goes and the new block's is
    /// created in the write, its neighbour and shape updates run per `flags`, and its level events
    /// queue in order with the caller's. A mod block entity starts with the data its
    /// `block_entity` hook gives, which gets this level. True when the block changed; false off an
    /// authoritative server, for a position that is not loaded or outside the build height, an
    /// invalid state, or the state it already is. It never loads a chunk.
    fn set_block(&mut self, _pos: [i32; 3], _state: BlockState, _flags: BlockUpdateFlags) -> bool {
        unimplemented!("LevelWriteHost::set_block")
    }
    /// Remove a block through `Level.removeBlock`, preserving its fluid. `moved` marks a piston move.
    fn remove_block(&mut self, _pos: [i32; 3], _moved: bool) -> bool {
        unimplemented!("LevelWriteHost::remove_block")
    }
    /// Change a block property through `native_set_block_property`.
    fn set_block_property(
        &mut self,
        _pos: [i32; 3],
        _key: &str,
        _value: &str,
        _flags: i32,
    ) -> bool {
        unimplemented!("LevelWriteHost::set_block_property")
    }
    /// Play a sound for nearby players through `play_sound`.
    fn play_sound(
        &mut self,
        _sound: &str,
        _at: [f64; 3],
        _source: usize,
        _volume: f32,
        _pitch: f32,
    ) -> bool {
        unimplemented!("LevelWriteHost::play_sound")
    }
    /// `ServerLevel.sendParticles` through `native_send_particles`.
    /// Item particles require `options.item_stack`; invalid stacks return false.
    fn send_particles(
        &mut self,
        _options: &ParticleOptions,
        _state: Option<BlockState>,
        _at: [f64; 3],
        _spread: [f64; 3],
        _speed: f64,
        _count: i32,
    ) -> bool {
        unimplemented!("LevelWriteHost::send_particles")
    }
    /// `LevelAccessor.levelEvent(null, id, pos, data)` through `native_level_event`: the event
    /// is queued with the write's own events, in order, and plays when the write is done.
    /// `LevelRef::level_event` takes the same `id` and `data`.
    fn level_event(&mut self, _id: i32, _pos: [i32; 3], _data: i32) -> bool {
        unimplemented!("LevelWriteHost::level_event")
    }
    /// Sets off a blast as `LevelRef::explode` does, for a hook that holds only this host
    /// (a block behaviour inside a level write): the blast cannot run inside the write, so
    /// it is queued like a level event and goes off as `Level.explode(source, ...)` when the
    /// write is done and its queued level events play, in the order queued. `source` is the
    /// exploding entity, or none; the causing entity comes from it, as for
    /// `LevelRef::explode`. True means queued, not exploded: a blast whose source or
    /// settings are refused when it runs explodes nothing and tells no hook. False, with
    /// nothing queued, off an authoritative server, for a centre or radius that is not
    /// finite or is over 64, or a centre in a chunk that is not loaded.
    fn explode(
        &mut self,
        _source: Option<EntityRef>,
        _center: [f64; 3],
        _radius: f32,
        _fire: bool,
        _interaction: ExplosionInteraction,
        _settings: ExplosionSettings,
    ) -> bool {
        unimplemented!("LevelWriteHost::explode")
    }
    /// Tell the neighbours of `pos` that a block changed there, as `LevelRef::update_neighbors`
    /// does from a server hook: `Neighbours` (`Level.updateNeighborsAt`),
    /// `NeighboursExcept(direction)` (`updateNeighborsAtExceptFromFacing`: a diode's front) or
    /// `OutputSignal` (`updateNeighbourForOutputSignal`). `source` is the state whose block
    /// vanilla passes as the one that changed. The updates run inside this write, in order with
    /// its own, so a part's `tick_block` can do what `DiodeBlock.updateNeighborsInFront` does.
    /// False, with nothing done, off an authoritative server, for a position that is not loaded,
    /// or for an invalid `source`.
    fn update_neighbors(
        &mut self,
        _pos: [i32; 3],
        _source: BlockState,
        _update: crate::NeighbourUpdate,
    ) -> bool {
        unimplemented!("LevelWriteHost::update_neighbors")
    }
    /// Tell the block at `pos` that `source`'s block beside it changed (`Level.neighborChanged`),
    /// as `LevelRef::neighbor_changed` does: a diode tells the block in front of it this before
    /// updating that block's neighbours. False as for `update_neighbors`.
    fn neighbor_changed(&mut self, _pos: [i32; 3], _source: BlockState) -> bool {
        unimplemented!("LevelWriteHost::neighbor_changed")
    }
}

/// Search parameters for `LevelRef::find_nearest_structure`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct StructureSearch {
    /// Where the search starts, in block coordinates; the distance is horizontal.
    pub origin: [i32; 3],
    /// How many rings of placement cells around the origin's are searched for
    /// random-spread structure sets (vanilla's `searchRadius`); `/locate` uses 100.
    pub radius: i32,
}

impl StructureSearch {
    /// The largest radius one synchronous search takes: `/locate`'s and an
    /// explorer map's 100 rings.
    pub const MAX_RADIUS: i32 = 100;

    /// The radius must be from 0 to [`Self::MAX_RADIUS`].
    pub fn new(origin: [i32; 3], radius: i32) -> Self {
        Self { origin, radius }
    }
}

/// The nearest structure start a search found.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct StructureSearchResult {
    /// Registry id of the structure, the tag's member that matched for a `#tag`.
    pub structure: String,
    /// Where `/locate` reports the start (`StructurePlacement.getLocatePos`):
    /// its chunk's corner at y 0, moved by the set's `locate_offset`.
    pub position: [i32; 3],
}

impl StructureSearchResult {
    /// Pair a found structure with its start position.
    pub fn new(structure: String, position: [i32; 3]) -> Self {
        Self {
            structure,
            position,
        }
    }
}

/// A structure a position is in, from `LevelRef::structures_at`: by its start's box, one of its
/// pieces as placed, or both.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct StructureAt {
    /// Registry id of the structure.
    pub structure: String,
    /// Whether its start's box holds the position (`StructureManager.getStructureAt`).
    pub in_box: bool,
    /// Whether one of its pieces, as placed, holds the position
    /// (`StructureManager.getStructureWithPieceAt`). A piece that settled below the box it was
    /// made in, as a shipwreck does, holds blocks outside the start's box.
    pub in_piece: bool,
}

impl StructureAt {
    /// A structure reaching a position, by its start's box and by a piece.
    pub fn new(structure: String, in_box: bool, in_piece: bool) -> Self {
        Self {
            structure,
            in_box,
            in_piece,
        }
    }
}

/// A structure start a chunk refers to, from `LevelRef::structure_starts`: the structure, the
/// chunk that owns the start, and its pieces as a save writes them (`id`, `BB`, a template
/// piece's `Template`, `TPX`, `TPY`, `TPZ` and `Rot`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct StructureStartAt {
    /// Registry id of the structure.
    pub structure: String,
    /// The chunk that owns the start.
    pub chunk: [i32; 2],
    /// Its pieces (`StructurePiece.createTag`); a piece Horizon cannot save is left out.
    pub pieces: Vec<Compound>,
}

impl StructureStartAt {
    /// A start of `structure` owned by `chunk`.
    pub fn new(structure: String, chunk: [i32; 2], pieces: Vec<Compound>) -> Self {
        Self {
            structure,
            chunk,
            pieces,
        }
    }
}

/// A loaded block entity from `LevelRef::block_entities`: its block's position and its type.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct BlockEntityAt {
    /// The position of its block.
    pub pos: [i32; 3],
    /// Registry id of its type (`BlockEntity.getType`): `minecraft:chest`.
    pub id: String,
}

impl BlockEntityAt {
    /// A block entity at `pos` of type `id`.
    pub fn new(pos: [i32; 3], id: String) -> Self {
        Self { pos, id }
    }
}

/// Why a server-wide game rule read was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum GameRuleReadError {
    /// No rule has this identifier.
    UnknownRule,
}
