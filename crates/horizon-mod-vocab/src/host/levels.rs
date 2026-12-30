//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The host's methods both sides share of the `levels` area, implemented by the game and reached through [`Host`].
#[horizon_mod_api_macros::host_area]
pub trait LevelsHost {
    /// Side: both.
    /// Whether a mod with the `horizon-mod.toml` id `id` is installed: a
    /// native, wasm or content package (Fabric's `FabricLoader.isModLoaded`,
    /// NeoForge's `ModList.isLoaded`). The list is fixed at startup.
    #[access(Metadata)]
    #[static_call]
    fn is_loaded(&self, id: &str) -> bool;
    /// Side: both.
    /// Find a loaded chunk in an open level: a server level in place or parked, or on a
    /// client the level it shows or one it views (`host.level`). None for a stale handle
    /// and a chunk the level does not hold.
    #[access(WorldOnly)]
    fn chunk(&self, level: LevelRef, pos: [i32; 2]) -> Option<ChunkRef>;
}
/// The handles' reads of the `levels` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait LevelsBackend {
    /// Side: server.
    /// Preview a moving structure's mass, local center and inertia from its
    /// selected cells in one read of an active or parked level. Loads no
    /// chunks, reserves nothing and leaves the world unchanged. This does
    /// not check whether the blocks can later be assembled.
    ///
    /// Select at most 4,096 non-air cells in at most 64 chunks. Each axis
    /// spans at most 127 blocks from the minimum corner. Only the selected
    /// cells count. Each is a uniform unit cube with the supplied mass of
    /// its block type, including a fluid block if selected. Properties,
    /// waterlogging and inventory contents add no separate mass.
    #[access(WorldOnly)]
    fn level_carrier_mass(
        &self,
        level: LevelRef,
        selection: &CarrierSelection,
    ) -> Result<CarrierMass, CarrierMassError>;
    /// Side: server.
    /// Whether a resident entity or player intersects the box from `origin` (inclusive)
    /// to `origin + size` (exclusive) in this level, in place or parked. Includes spectators.
    /// Call from `server_tick` or a global `scheduled_task`. Loads nothing. An incomplete view
    /// returns an error, never a false empty answer. Uses the same bounds and work limits
    /// as [`LevelRef::exchange_region`]. The answer reserves nothing.
    #[access(WorldOnly)]
    fn level_region_occupied(
        &self,
        level: LevelRef,
        origin: [i32; 3],
        size: [i32; 3],
    ) -> Result<bool, RegionExchangeError>;
    /// Side: server.
    /// Whether any watered-area ticket covers this block. Minimum bounds are inclusive and
    /// maximum bounds exclusive on all three axes. Reads active and parked levels, loads no
    /// chunks, and calls no mod predicates. False on clients or for a stale/unavailable level.
    #[access(WorldOnly)]
    fn level_has_water_ticket(&self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Where this End gateway points before travel starts. Use the entrance from
    /// `player_teleport_end_gateway` to check the target before deciding to cancel.
    /// Reads only the loaded entrance, even for an exit in another chunk. Does
    /// not load chunks, start a search, place tickets or start a cooldown.
    /// A gateway without a saved exit outside the End returns [`PortalError::NoExit`].
    /// Use [`LevelRef::portal_destination`] for the landing once the exit is loaded.
    #[access(WorldOnly)]
    fn level_end_gateway_target(
        &self,
        level: LevelRef,
        gateway: [i32; 3],
    ) -> Result<EndGatewayTarget, PortalError>;
    /// Side: server.
    /// Where a non-player entity of box `size` (`[width, height]`), centred in the portal
    /// block at `portal_pos`, arrives. Reads loaded state only (in place or parked) without
    /// opening levels, loading chunks, firing hooks, placing tickets, playing sounds, or
    /// rebuilding the End platform.
    ///
    /// - Nether portal: scaled and border-clamped approximate exit, closest portal within
    ///   16 blocks into the Nether or 128 out, vanilla's placement and yaw turn (`0` or `90`).
    /// - End portal: the End's fixed spawn (`Set(90)` yaw, `Turn(0)` pitch), or out of the
    ///   End the world's shared spawn (`Turn(spawn_yaw)`, `Turn(spawn_pitch)`).
    /// - End gateway: its stored exit (`Turn(0)`, `Turn(0)`).
    ///
    /// Returns [`PortalError::ChunksNotLoaded`] if the destination level is not open or any
    /// chunk read by the entry rectangle, search radius, exit rectangle, or collision-free
    /// placement is unloaded.
    #[access(WorldOnly)]
    fn level_portal_destination(
        &self,
        level: LevelRef,
        portal_pos: [i32; 3],
        size: [f64; 2],
    ) -> Result<PortalExit, PortalError>;
    /// Side: server.
    /// `ServerLevel.findClosestBiome3d`: search this level's generator for an id or `#tag`.
    /// The result follows vanilla's sampled spiral and vertical order; it is not a search
    /// through edited biome cells. Does not load resident chunks or switch parked levels.
    /// None for no match, a stale/unavailable level, an unavailable generator, a negative
    /// radius, nonpositive sampling steps, or a potential sample count above
    /// [`BiomeSearch::MAX_SAMPLES`] (see [`BiomeSearch::new`] for the work formula).
    /// Positive vertical steps larger than the build height sample only the clamped origin.
    #[access(WorldOnly)]
    fn level_find_closest_biome(
        &self,
        level: LevelRef,
        biome: &str,
        parameters: BiomeSearch,
    ) -> Option<BiomeSearchResult>;
    /// Side: server.
    /// `ServerLevel.findNearestMapStructure` without skipping known starts: the
    /// nearest start of `structure`, an id or a `#tag`, searched in this
    /// level's generator as `/locate structure` does. Random-spread structure
    /// sets are searched in squares of placement cells out to
    /// [`StructureSearch::radius`]; concentric rings (strongholds) check every
    /// ring position whatever the radius. Starts are built as the search needs
    /// them, without loading or generating chunks or switching parked levels.
    /// None for no start, a structure that does not generate in this level,
    /// a world without structures, a stale level, a client, a negative radius,
    /// one above [`StructureSearch::MAX_RADIUS`], and an origin outside the
    /// world's 30,000,000-block bound.
    #[access(WorldOnly)]
    fn level_find_nearest_structure(
        &self,
        level: LevelRef,
        structure: &str,
        parameters: StructureSearch,
    ) -> Option<StructureSearchResult>;
    /// Side: server.
    /// `StructureManager.getStructureAt` and `getStructureWithPieceAt` in one read: every
    /// structure the chunk at `pos` refers to whose start's box or one of whose pieces, as
    /// placed, holds `pos`, with which of the two (`in_box`, `in_piece`). Reads the level in place or
    /// parked from the starts the generator holds: loads no chunk and builds no start. Empty
    /// for a chunk that refers to no structure there; None on a client, for a stale or
    /// unavailable level, for a chunk that isn't loaded and for one whose references the level
    /// can't resolve now (a level without generated terrain, or starts the generator no longer
    /// holds).
    #[access(WorldOnly)]
    fn level_structures_at(&self, level: LevelRef, pos: [i32; 3]) -> Option<Vec<StructureAt>>;
    /// Side: server.
    /// The structure starts chunk `chunk` refers to (`LevelChunk.getAllReferences` and
    /// `StructureManager.startsForStructure`), each once, with the chunk that owns the start and
    /// its pieces as a save writes them. As `level_structures_at`, it loads no chunk and builds
    /// no start. None on a client, for a stale level, for a chunk that isn't loaded and for one
    /// whose references can't be resolved now (a start the generator no longer holds).
    #[access(WorldOnly)]
    fn level_structure_starts(
        &self,
        level: LevelRef,
        chunk: [i32; 2],
    ) -> Option<Vec<StructureStartAt>>;
    /// Side: both.
    /// The block entities in the box from `min` to `max`, maxima exclusive, in the chunks of it
    /// that are loaded (`LevelChunk.getBlockEntities` over those chunks; Paper's
    /// `Chunk.getTileEntities`): each one's position and type id, sorted by position (x, then y,
    /// then z). Reads the level in place or parked, or on a client the level it shows (as
    /// `block_entity` does), and loads nothing; a block entity out for its own tick is not
    /// listed during that tick. None for a stale or unavailable level, for an empty box (a
    /// minimum not below its maximum), for one wholly outside the level's height and for one
    /// over more than 64 chunks.
    #[access(WorldOnly)]
    fn level_block_entities(
        &self,
        level: LevelRef,
        min: [i32; 3],
        max: [i32; 3],
    ) -> Option<Vec<BlockEntityAt>>;
    /// Side: both.
    /// `Level.getSkyDarken`: the sky-light reduction from dimension, time and weather.
    /// Reads any loaded server level, including parked levels, or the current client level.
    /// None for a stale or unavailable level. Does not load chunks.
    #[access(WorldOnly)]
    fn level_get_sky_darken(&self, level: LevelRef) -> Option<i32>;
    /// Side: both.
    /// `level.environmentAttributes().getValue(attribute, pos)` for a float environment
    /// attribute (`visual/sky_light_factor`, `gameplay/sky_light_level`; the `minecraft:`
    /// namespace may be left out): the level's stack of dimension type, timelines on its clock
    /// and weather, with the one biome at `pos` and no spatial interpolation (the noise biome,
    /// or the block's biome for an attribute with full-resolution biomes). Reads an active or
    /// parked server level, or the client's current one as `level_environment_value` does, and
    /// loads nothing; a biome layer of an unloaded column is skipped.
    /// None for a stale or unavailable level, an unknown attribute and one that isn't a float.
    #[access(WorldOnly)]
    fn level_environment_float(
        &self,
        level: LevelRef,
        attribute: &str,
        pos: [f64; 3],
    ) -> Option<f32>;
    /// Side: both.
    /// `level.environmentAttributes().getValue(attribute, pos)` as `level_environment_float`
    /// reads it, for every attribute whose value is a boolean, a tri-state, a number, a colour or
    /// the moon phase (`gameplay/water_evaporates`, `visual/sky_color`, `visual/moon_phase`).
    /// On a client it is the current level's, with its server's dimension type, clocks and
    /// weather and the resource packs' changes: the value at `pos`, not the sky's as drawn, which
    /// mixes the biomes around the camera. A client is not sent every `gameplay/` attribute
    /// (`EnvironmentAttribute.isSyncable`); it answers None for those, where vanilla's client
    /// answers the default.
    /// None too for a stale or unavailable level, an unknown attribute and one of another kind
    /// (music, ambient sounds and particles, bed rules, villager activities).
    #[access(WorldOnly)]
    fn level_environment_value(
        &self,
        level: LevelRef,
        attribute: &str,
        pos: [f64; 3],
    ) -> Option<EnvironmentValue>;
    /// Side: both.
    /// `BlockGetter.getBlockFloorHeight` with the normal collision shapes and an empty
    /// entity context. The result is relative to the block: negative infinity means no floor.
    /// None for a stale level, an unloaded column or a position outside build height.
    /// Reads parked server levels and the current client level without loading chunks.
    #[access(WorldOnly)]
    fn level_block_floor_height(&self, level: LevelRef, pos: [i32; 3]) -> Option<f64>;
    /// Side: server.
    /// The biome id selected by `LevelReader.getBiome` and this level's biome zoom.
    /// Reads an active or parked server level. None for a
    /// stale handle or an unloaded selected noise column. Never generates or loads chunks.
    #[access(WorldOnly)]
    fn level_biome_at(&self, level: LevelRef, pos: [i32; 3]) -> Option<String>;
    /// Side: both.
    /// The entry ids (`addon:fire`) of a datapack registry a mod declared
    /// (`declare_datapack_registry`), sorted, as this world session last loaded them. On a client
    /// they are the ones its server sent at the join and after each reload, and only for a
    /// registry declared `Required` or `Optional`. None for a stale or parked level and a
    /// registry no mod declared (or, on a client, one the server did not send). Reads nothing
    /// from disk.
    #[access(WorldOnly)]
    fn level_datapack_entries(&self, level: LevelRef, registry: &str) -> Option<Vec<String>>;
    /// Side: both.
    /// A handle to `entry` of `registry` at the generation now loaded (on a client, the one its
    /// server last sent). A handle kept across a reload fails its next read with
    /// `StaleGeneration`, one from an earlier world session with `WrongSession`. A stale or parked
    /// level and a registry no mod declared are `UnknownRegistry`; an entry no pack defines is
    /// `MissingEntry`.
    #[access(WorldOnly)]
    fn level_datapack_handle(
        &self,
        level: LevelRef,
        registry: &str,
        entry: &str,
    ) -> Result<DatapackHandle, DatapackReadError>;
    /// Side: both.
    /// The decoded fields of the entry a handle names, in the registry's schema order, as plain
    /// values: a copy, which carries no authority after the read. The handle is checked first
    /// (session, then generation), then the entry; the errors are those of
    /// [`level_datapack_handle`](Self::level_datapack_handle).
    #[access(WorldOnly)]
    fn level_datapack_read(
        &self,
        level: LevelRef,
        handle: &DatapackHandle,
    ) -> Result<Vec<(String, DatapackValue)>, DatapackReadError>;
    /// Side: both.
    /// How fast `tool` (None is an empty hand) mines the block at `pos`: the tool's own mining
    /// speed on that block (`ItemStack.getDestroySpeed`, 1.0 for no tool; for a block it has no
    /// rule for, the tool's default mining speed), before the player's enchantments, attributes, water, ground and
    /// `player_break_speed` hooks, which `player_break_speed` itself hears. None for a stale
    /// handle or an unloaded or out-of-height position. Reads no chunks.
    #[access(WorldOnly)]
    fn level_block_break_speed(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        tool: Option<&ItemStack>,
    ) -> Option<f32>;
    /// Side: client.
    /// The biome in the client's current level (`LevelReader.getBiome`). None before
    /// login, for a stale or foreign dimension, or an unloaded selected column. Never loads chunks.
    #[access(WorldOnly)]
    fn level_client_biome(&self, level: LevelRef, pos: [i32; 3]) -> Option<String>;
    /// Side: both.
    /// A biome's natural spawners by category (`MobSpawnSettings.getMobs`), from the level's
    /// biome table, data packs and biome modifiers included, categories sorted by name. None for a
    /// stale handle or an unknown biome. This is the biome's own list; `potential_spawns` is
    /// what a position gets after mods edit it. Reads no chunks.
    #[access(WorldOnly)]
    fn level_biome_spawners(&self, level: LevelRef, biome: &str) -> Option<Vec<BiomeSpawners>>;
    /// Side: both.
    /// A biome's own sky, fog and water colours (`BiomeSpecialEffects`), from the level's biome
    /// table. None for a stale handle or an unknown biome. Reads no chunks.
    #[access(WorldOnly)]
    fn level_biome_effects(&self, level: LevelRef, biome: &str) -> Option<BiomeEffects>;
    /// Side: both.
    /// Whether a biome is in a biome tag (`Holder.is(TagKey)`), by the level's tag tables: the
    /// vanilla tags, the world's data packs and mods' biome tags merged. `tag` is a namespaced
    /// id (`minecraft:is_forest`), with or without a leading `#`. A tag no pack defines holds
    /// nothing, so false. None for a stale handle, an unknown biome or a level that has no tag
    /// tables loaded. Reads no chunks.
    #[access(WorldOnly)]
    fn level_biome_in_tag(&self, level: LevelRef, biome: &str, tag: &str) -> Option<bool>;
    /// Side: both.
    /// A biome's climate by id (`minecraft:plains`), from the level's biome table, data packs
    /// included: temperature, downfall, whether it has precipitation and the frozen modifier
    /// (`Biome.ClimateSettings`). None for a stale handle or an unknown biome. Reads no chunks.
    #[access(WorldOnly)]
    fn level_biome_properties(&self, level: LevelRef, biome: &str) -> Option<BiomeProperties>;
    /// Side: both.
    /// `Biome.getHeightAdjustedTemperature` for the biome at `pos` (`LevelReader.getBiome`),
    /// applying the biome's temperature modifier (such as `frozen`) and altitude cooling above
    /// `sea_level + 17` using the level's sea level. Reads an active or parked server level,
    /// or the client's current synchronized level. None for a stale or unavailable handle, or
    /// an unloaded selected noise column. Never loads or generates chunks.
    #[access(WorldOnly)]
    fn level_temperature_at(&self, level: LevelRef, pos: [i32; 3]) -> Option<f32>;
    /// Side: both.
    /// `Biome.getPrecipitationAt` for the biome at `pos` (`LevelReader.getBiome`), using the
    /// level's sea level: `None` if the biome has no precipitation, `Rain` if its
    /// height-adjusted temperature at `pos` is at least `0.15`, else `Snow`. Reads an active
    /// or parked server level, or the client's current synchronized level. None for a stale or
    /// unavailable handle, or an unloaded selected noise column. Never loads or generates chunks.
    #[access(WorldOnly)]
    fn level_precipitation_at(&self, level: LevelRef, pos: [i32; 3]) -> Option<BiomePrecipitation>;
    /// Side: both.
    /// The dimension's logical height (`ServerLevel.getLogicalHeight`), which may differ
    /// from build height. Reads active and parked server levels or the client's current level.
    /// None for a stale or unavailable level. Does not load chunks.
    #[access(WorldOnly)]
    fn level_logical_height(&self, level: LevelRef) -> Option<i32>;
    /// Side: server.
    /// The level's world border as [min_x, min_z, max_x, max_z], using the
    /// previous size while it moves. Each level keeps its own border. None for a
    /// stale handle or a closed level.
    #[access(WorldOnly)]
    fn level_world_border(&self, level: LevelRef) -> Option<[f64; 4]>;
    /// Side: server.
    /// `getDamagePerBlock` / `getSafeZone`: how strongly the border damages players past
    /// the safe zone, and how far outside they are safe. Reads active and parked levels, loads
    /// no chunks, and calls no mod predicates. None for a stale handle, unopened level, or
    /// client. Returns `(per_block, safe_zone)`.
    #[access(WorldOnly)]
    fn level_world_border_damage(&self, level: LevelRef) -> Option<(f64, f64)>;
    /// Side: server.
    /// `getWarningBlocks` / `getWarningTime`: how near the border, in blocks, and how soon a
    /// shrinking border reaches the player, in ticks, before their screen tints red. Reads
    /// active and parked levels, loads no chunks, and calls no mod predicates. None for a
    /// stale handle, unopened level, or client. Returns `(distance, ticks)`.
    #[access(WorldOnly)]
    fn level_world_border_warning(&self, level: LevelRef) -> Option<(i32, i32)>;
    /// Side: both.
    /// The name of a dimension's key.
    #[access(Metadata)]
    fn dimension_key_id(&self, key: DimensionKey) -> Option<String>;
    /// Side: server.
    /// A handle for chunk `pos` of an open level, loaded or not, so a mod can
    /// force an unloaded chunk. None for a stale handle, on a client, and for
    /// a chunk outside the world (`ChunkPos` past 30 million blocks).
    #[access(WorldOnly)]
    fn level_chunk_ref(&self, level: LevelRef, pos: [i32; 2]) -> Option<ChunkRef>;
    /// Side: server.
    /// Whether `/forceload` holds the chunk (`ServerLevel.getForcedChunks`),
    /// loaded or not; a mod's own ticket on it does not count. None for a stale handle or on a client.
    #[access(WorldOnly)]
    fn chunk_forced(&self, chunk: ChunkRef) -> Option<bool>;
    /// Side: server.
    /// The level's force-loaded chunks (`/forceload query`), sorted as
    /// the command lists them. None for a stale handle or on a client.
    #[access(WorldOnly)]
    fn level_forced_chunks(&self, level: LevelRef) -> Option<Vec<[i32; 2]>>;
    /// Side: server.
    /// The chunk tickets `controller` holds in the level, as (owner, chunk
    /// position, natural_spawning), in order. None for a stale handle, on a
    /// client, outside a mod's hook and for another mod's controller.
    #[access(WorldOnly)]
    fn level_mod_forced_chunks(
        &self,
        level: LevelRef,
        controller: TicketController,
    ) -> Option<Vec<(TicketOwner, [i32; 2], bool)>>;
    /// Side: both.
    /// Whether this chunk is loaded; false for a stale handle and an unloaded chunk.
    #[access(WorldOnly)]
    fn chunk_loaded(&self, chunk: ChunkRef) -> bool;
    /// Side: both.
    /// The status of a loaded chunk. Proto chunks are not exposed here.
    #[access(WorldOnly)]
    fn chunk_status(&self, chunk: ChunkRef) -> Option<ChunkStatus>;
    /// Side: server.
    /// `ChunkHolder.getFullStatus`: the resident chunk's propagated loading status, independent
    /// of its simulation level. Reads active and parked levels and never loads a chunk.
    /// None on a client, for a stale or unavailable level, or when the chunk is not loaded.
    #[access(WorldOnly)]
    fn chunk_full_status(&self, chunk: ChunkRef) -> Option<FullChunkStatus>;
    /// Side: server.
    /// `TicketStorage.getTickets`: the direct tickets on this loaded chunk, sorted by kind
    /// then level. Propagated tickets from other chunks are not listed. A loaded chunk with
    /// no direct tickets gives an empty list. Reads active and parked levels without loading
    /// chunks. None on a client, for a stale or unavailable level, or for an unloaded chunk.
    #[access(WorldOnly)]
    fn chunk_tickets(&self, chunk: ChunkRef) -> Option<Vec<ChunkTicket>>;
    /// Side: both.
    /// Every section of a loaded chunk, bottom to top, each as `SectionData` says: blocks and
    /// biomes as palettes of canonical text, the counts of non-air and fluid blocks, and the stored
    /// block and sky light. A read of memory, about the cost of reading the chunk's blocks one by
    /// one; it loads nothing. On a server, for a chunk that is not loaded read the save with
    /// `read_saved_chunk`; on a client it reads the level it shows or one it views, from what the
    /// server sent. None for a stale handle, a chunk that is not loaded, and a chunk of a level
    /// this host does not have open.
    #[access(WorldOnly)]
    fn chunk_sections(&self, chunk: ChunkRef) -> Option<Vec<SectionData>>;
    /// Side: both.
    /// The 256 column heights of a loaded chunk by `kind`, in vanilla's heightmap order
    /// (`x + z * 16`, each 0 to 15 inside the chunk): for each column the y one above its highest
    /// block that counts for `kind`, as `surface_heights` gives it, or the level's bottom for a
    /// column with none. A read of memory; it loads nothing, and it reads a chunk of a parked
    /// server level as well as one in place, or on a client the level it shows or one it views.
    /// None for a stale handle and a chunk that is not loaded.
    #[access(WorldOnly)]
    fn chunk_heightmap(&self, chunk: ChunkRef, kind: Heightmap) -> Option<Vec<i16>>;
    /// Side: server.
    /// Last saved write in whole seconds since the Unix epoch. Anvil uses the chunk's header
    /// timestamp. Native storage checks the chunk index and reads the region file's modification
    /// time (or now if unavailable), so a neighbour's write can make the chunk look newer.
    /// A write still waiting for the region writer reads as the time of
    /// this call. None for a chunk the save does not hold (never saved, erased, or still being
    /// generated), a chunk outside the world, a stale handle and a client. Loaded chunks are
    /// answered from the file too, so a chunk edited since its last save reads as older than it
    /// is. Anvil reads the header in memory after opening the region file once.
    /// Works for the level in place and for a parked one.
    #[access(WorldOnly)]
    fn level_saved_chunk_modified(&self, level: LevelRef, pos: [i32; 2]) -> Option<i64>;
    /// Side: server.
    /// Where the chunk request `chunk_request_ticket` stands. None for a stale handle, a request
    /// that was released, and one whose level closed.
    #[access(WorldOnly)]
    fn chunk_request_ticket_state(
        &self,
        chunk_request_ticket: ChunkRequestTicket,
    ) -> Option<ChunkTicketState>;
    /// Side: server.
    /// Where the read `read` of `level_read_saved_chunk` stands. None for an id that was never
    /// given, was taken, or expired, and for a stale handle.
    #[access(WorldOnly)]
    fn level_saved_chunk_state(&self, level: LevelRef, read: u64) -> Option<SavedChunkState>;
    /// Side: server.
    /// Whether the chunk passes vanilla's seeded slime-chunk test, independent of
    /// dimension, height, biome and other spawn conditions. Works for unloaded chunks
    /// in active or parked open levels. None for a stale level, a client or a chunk
    /// outside world bounds. Does not load chunks or advance the world's random stream.
    #[access(WorldOnly)]
    fn chunk_is_slime_chunk(&self, chunk: ChunkRef) -> Option<bool>;
    /// Side: server.
    /// `ChunkMap.getPlayers(pos, false)`: the players watching this chunk, those
    /// it is inside the view of and was sent to, in the order the server keeps
    /// its players. A player watches it from its `chunk_watch` until it leaves
    /// the view; Horizon's far-ring columns past the view distance are not
    /// watched. Fake players watch nothing. Loaded or not, a chunk nobody
    /// watches gives an empty list. None on a client and for a stale handle.
    #[access(WorldOnly)]
    fn chunk_watchers(&self, chunk: ChunkRef) -> Option<Vec<PlayerRef>>;
    /// Side: both.
    /// The section Y coordinates (bottom up, `min_y / 16` upward) of this loaded chunk
    /// whose palette may contain any state of `block` (`PalettedContainer.maybeHas`).
    /// Lets mods skip sections that cannot hold `block` without reading every block.
    /// A section whose palette is global or retains an unused entry for `block` may be
    /// included even if no block in it currently has that state. Returns `None` for a
    /// stale handle, or when the chunk is not loaded.
    #[access(WorldOnly)]
    fn chunk_sections_with_block(&self, chunk: ChunkRef, block: BlockKey) -> Option<Vec<i32>>;
    /// Side: server.
    /// Match and assemble through the engine's recipe matcher, without consuming inputs.
    /// Covers minecraft:crafting, smelting, blasting, smoking, campfire_cooking,
    /// stonecutting and smithing, including data-pack recipes of those types.
    /// Registered crafting serializers match through minecraft:crafting. Read-only and unregistered
    /// mod-owned types return RecipeLookupError::NotMatchable; cache recipes_of_type once
    /// per load/reload and match those in mod memory (no per-tick host crossing).
    /// A valid input without a match returns Ok(None); invalid shapes/items and unavailable
    /// levels are typed refusals. Crafting dimensions are 1 through 3, with row-major slots.

    #[access(WorldOnly)]
    fn level_recipe_for(
        &self,
        level: LevelRef,
        recipe_type: &Identifier,
        inputs: &RecipeInput,
    ) -> Result<Option<RecipeMatch>, RecipeLookupError>;
    /// Side: server.
    /// Every available member of the server level's entity lookup
    /// (`ServerLevel.getAllEntities`), including spectators and entities outside
    /// any spatial query. Dragon parts are not lookup members.
    /// Returns None on a remote client, for a stale handle or a parked level.
    /// Returns None while any lookup member is temporarily extracted, rather
    /// than returning an incomplete list.
    /// Order is lookup admission order, preserved across temporary extraction;
    /// removal and re-admission moves an entity to the end. A chunk's entities
    /// join in the order it stored them: section by section, each in admission
    /// order, as vanilla stores them. An entity that moved into another section
    /// since it joined keeps its admission place there, where vanilla moves it
    /// to the end of that section. Zero runtime IDs fall back to stable storage
    /// join order, not runtime admission order. Unregistered entity kinds have
    /// no authoritative lookup handle and are omitted. These limitations mean
    /// saved-world and whole-level ordering parity is not guaranteed.
    /// Allocates a result buffer, not one allocation per entity; sorting is
    /// O(n log n), followed by one authoritative handle lookup per candidate.
    #[access(WorldOnly)]
    fn level_all_entities(&self, level: LevelRef) -> Option<Vec<EntityRef>>;
    /// Side: server.
    /// Finds a loaded entity by UUID in this server level (`ServerLevel.getEntity(UUID)`).
    /// Returns `None` on a remote client, for a stale handle or a parked level, for unloaded
    /// entities, entities in another level, and dragon parts. It also returns `None` for
    /// entities held out of lookup, taken from their resident storage, unavailable under a
    /// scoped item loan, queued for removal, or vehicles undergoing destruction.
    /// The lookup leaves entity and level state alone.
    #[access(WorldOnly)]
    fn level_entity_by_uuid(&self, level: LevelRef, uuid: EntityUuid) -> Option<EntityRef>;
    /// Side: server.
    /// Every dropped item entity of the level with its complete stack, in the order
    /// `level_all_entities` walks (`Level.getEntitiesOfClass(ItemEntity.class, ...)` over
    /// the whole level, without a box). An item held out while it ticks is left out, and a
    /// stack's `ItemEntity` handle is not needed: the entity ID names the item. None for a
    /// stale handle, a level not in place and a client. A mod that needs the items near a
    /// point should use `level_entities_in` and `item_entity`, which return less.
    #[access(WorldOnly)]
    fn level_item_entities(&self, level: LevelRef) -> Option<Vec<(EntityRef, ItemStack)>>;
    /// Side: both.
    /// Entities whose bounding boxes intersect this box (`Level.getEntities`).
    /// Face-only contact does not intersect; spectator players are excluded.
    /// Returns None for a stale handle or a parked level: its entity handles
    /// cannot resolve until the level is in place, and for a bound that is not
    /// finite (NaN or infinite). A minimum above its maximum is the same box
    /// with the two swapped, as vanilla's `AABB`. On a client (`ClientLevel`),
    /// the entities the server tracks to it, other players among them, and the
    /// window's own player, with the same walk. A display's zero-size physical
    /// box intersects when its position is strictly inside the query.
    /// None there before login and for a level it does not show. The walk
    /// is in entity-list order, with item frames and paintings, then displays (by entity id on a
    /// client) before the dragon and the final player entries. Every entity list is walked
    /// once per call: O(entities) regardless of the box. Each overlapping mob
    /// resolves through a mob-list scan: O(K*N) for K overlapping mobs and N mobs. Tridents do not
    /// resolve; other special entities (such as cushions and end crystals)
    /// are not on the entity-list walk. The dragon follows ordinary entities;
    /// its eight intersecting parts follow players in vanilla hash-table order (`Level.getEntities`).
    /// During `hears_projectile_impacts`, the projectile list is taken out of
    /// the game and is not visible; it is restored for `projectile_impact`.
    #[access(WorldOnly)]
    fn level_entities_in(
        &self,
        level: LevelRef,
        min: [f64; 3],
        max: [f64; 3],
    ) -> Option<Vec<EntityRef>>;
    /// Side: server.
    /// `ServerLevel.players`: the online players in this level, parked or in
    /// place, each once under their own UUID, also during a guest's turn. Fake
    /// players are not listed, as vanilla's list leaves out connectionless
    /// players; a player displaced by a nested guest turn is not listed either,
    /// since its handle cannot resolve until that turn ends. None on a client
    /// and for a stale handle.
    #[access(WorldOnly)]
    fn level_online_players(&self, level: LevelRef) -> Option<Vec<PlayerRef>>;
    /// Side: both.
    /// The block state ID at `pos` (`Level.getBlockState`), without formatting a string.
    /// None for a chunk that isn't loaded or a `y` outside the world. On a client, the
    /// state is the one the server sent for a chunk the client holds, in the level it shows
    /// or in one the server opened for viewing (`host.level`): a viewed level reads its own
    /// world, never the player's, and never loads a column.
    #[access(WorldOnly)]
    fn level_block_state(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockState>;
    /// Side: both.
    /// Whether bone meal would work on the block at `pos` now
    /// (`BonemealableBlock.isValidBonemealTarget`): young wheat yes, ripe wheat and stone no.
    /// Asks the mods' `is_valid_bonemeal_target` hook too, and changes nothing. As in vanilla, a
    /// client says no for a sapling, an azalea and a mushroom, which only a server can judge.
    /// None for a position that isn't loaded, a stale, parked or viewed level, and in a listener
    /// for a block change that a later one has already replaced.
    #[access(WorldOnly)]
    fn level_is_valid_bonemeal_target(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// Preview a held tool's transformation without changing the block or stack. The existing
    /// block-tool hook fires with `simulated` true; listeners must not mutate the level in a
    /// simulation. The player must be live in the level in place, and the block must be loaded;
    /// parked levels cannot provide the hook's level context. A stale handle, invalid face,
    /// unavailable player or level, or no transformation returns None.
    #[access(WorldOnly)]
    fn level_block_transform(
        &self,
        level: LevelRef,
        player: PlayerRef,
        hand: Hand,
        stack: &ItemStack,
        pos: [i32; 3],
        hit: BlockHit,
    ) -> Option<BlockTransformPreview>;
    /// Side: both.
    /// The block at `pos` without its properties: `minecraft:oak_stairs`.
    /// None as for `block_state`. API 381.
    #[access(WorldOnly)]
    fn level_block(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockKey>;
    /// Side: both.
    /// Property `key` of the block state at `pos` (`BlockState.getValue`):
    /// `east` for `facing`. None for a block without it, or as for
    /// `block_state`. API 381.
    #[access(WorldOnly)]
    fn level_block_property(&self, level: LevelRef, pos: [i32; 3], key: &str) -> Option<String>;
    /// Side: server.
    /// Whether this is the level in place: the one the server ticks now, whose block entities
    /// the game's own capabilities read and write and whose capabilities
    /// `LevelRef::capability` looks up. False for a level parked while the server ticks
    /// another (its blocks can still be read), for a handle of an earlier open, and on a
    /// client.
    #[access(WorldOnly)]
    fn level_in_place(&self, level: LevelRef) -> bool;
    /// Side: both.
    /// Whether `pos` is inside the world's height and its chunk is loaded
    /// (`Level.isLoaded`, which is false outside `isInValidBounds`): a block
    /// read or write there finds the world. False on a client or for a stale
    /// handle: the position is not loaded here. On a client, a chunk it holds is loaded
    /// (`ClientLevel.hasChunkAt`). API 381.
    #[access(WorldOnly)]
    fn level_is_loaded(&self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Whether a resident block offers an item handler during provider discovery.
    #[access(WorldOnly)]
    fn level_has_item_capability(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        side: Option<Direction>,
    ) -> Option<bool>;
    /// Side: server.
    /// Whether `pos` is inside a village (`ServerLevel.isVillage`: within one section of an
    /// occupied village POI section, using the same occupied POI sections as raid logic).
    /// Reads already-loaded chunks only, without loading chunks or adding tickets.
    /// Returns [`LevelReadError::Stale`] for a stale or unopened level handle, and
    /// [`LevelReadError::Unavailable`] on a client, without a backend, or when `pos` is
    /// outside build height or in an unloaded chunk.
    #[access(WorldOnly)]
    fn level_is_village(&self, level: LevelRef, pos: [i32; 3]) -> Result<bool, LevelReadError>;
    /// Side: both.
    /// The stored light of one layer at `pos` (`BlockAndLightGetter.getBrightness`), 0 to 15.
    /// None as for `block_state`: a position that isn't loaded has no light to read. On a client,
    /// the level it shows or a level opened for viewing, the light the server sent.
    #[access(WorldOnly)]
    fn level_brightness(&self, level: LevelRef, layer: LightLayer, pos: [i32; 3]) -> Option<i32>;
    /// Side: both.
    /// The lowest block `y` and the height of the level
    /// (`LevelHeightAccessor.getMinY`, `getHeight`). Reads any loaded server level
    /// or the client's current level. None for a stale handle, before client login,
    /// or for a dimension unavailable on this side. Does not load chunks. API 381.
    #[access(WorldOnly)]
    fn level_height(&self, level: LevelRef) -> Option<(i32, i32)>;
    /// Side: both.
    /// `Level.isInWorldBounds`: `pos` within 30,000,000 blocks on x and z and inside the level's
    /// build height. None as for `native_level_height`. Does not load chunks.
    #[access(WorldOnly)]
    fn level_in_world_bounds(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: both.
    /// `Level.isInSpawnableBounds`: 30,000,000 blocks on x and z, 20,000,000 on y. None as for
    /// `native_level_height`. Does not load chunks.
    #[access(WorldOnly)]
    fn level_in_spawnable_bounds(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// `Some(true)` when this resident, in-bounds position has entity-ticking tickets.
    /// `Some(false)` for unloaded or out-of-bounds positions or tickets that forbid ticking.
    /// With no ticket system, resident in-bounds chunks tick; an active but empty ticket
    /// system permits none. This reads the current ticket decision, not a tick guarantee.
    /// `None` for stale handles, a client or a level not currently in place. Parked
    /// levels cannot answer because the live ticket state belongs to the level in place.
    /// Does not load chunks. Each call shares the ticket map through a reference count;
    /// it does not allocate a memo table or refresh a resident-chunk cache.
    #[access(WorldOnly)]
    fn level_entity_ticking(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// `Some(true)` when scheduled blocks, block events and block entities can tick here:
    /// a resident, in-bounds position with block-ticking tickets and no pending entities.
    /// `Some(false)` for unloaded or out-of-bounds positions, tickets that forbid ticking,
    /// or a chunk waiting for its entities. With no ticket system, resident in-bounds
    /// chunks with no pending entities tick; an active but empty ticket system permits none.
    /// `None` for stale handles, a client or a level not currently in place. Parked
    /// levels cannot answer because the live ticket state belongs to the level in place.
    /// Does not load chunks. Each call shares the ticket map through a reference count
    /// and borrows the pending-entity set without copying it or allocating a memo table.
    #[access(WorldOnly)]
    fn level_should_tick_blocks_at(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;

    /// Side: both.
    /// The level's game time (`Level.getGameTime`). On clients this is the
    /// synchronized time advanced by the local level tick. API 381.
    #[access(WorldOnly)]
    fn level_game_time(&self, level: LevelRef) -> Option<i64>;
    /// Side: both.
    /// The time of day in ticks (`Level.getOverworldClockTime`), shared by
    /// every level; it keeps counting past 24000. On a client, the synchronized
    /// Overworld clock, advanced at its server-supplied rate, even when the
    /// displayed dimension has a different default clock. API 381.
    #[access(WorldOnly)]
    fn level_day_time(&self, level: LevelRef) -> Option<i64>;
    /// Side: server.
    /// The time of the level's own clock in ticks: the clock its dimension type names as
    /// `default_clock`, which its sky, spawning and beds go by and `/time` sets there. A mod's
    /// level with a `day_cycle` clock of its own counts it apart from the Overworld's; a level
    /// without a default clock, like the Nether, is None, as is a stale handle and a client.
    #[access(WorldOnly)]
    fn level_clock_time(&self, level: LevelRef) -> Option<i64>;
    /// Side: server.
    /// The next clock time after [`level_clock_time`](Self::level_clock_time) at which the
    /// level's own clock reaches `marker`, a time marker of its timelines (as `/time set <marker>`
    /// moves to it). Today only the Overworld's clock defines markers, so a level following any
    /// other clock (a mod dimension's own) answers None for every marker. None too for a marker
    /// the clock does not define, a time past `i64::MAX`, a level without a default clock, a stale
    /// handle and a client.
    #[access(WorldOnly)]
    fn level_clock_marker_time(&self, level: LevelRef, marker: &Identifier) -> Option<i64>;
    /// Side: both.
    /// `FluidState.getFlow` at `pos`: the current that pushes an entity there, after the
    /// `fluid_flow` hook, as entities feel it. Zero where no fluid flows. None as for
    /// `block_state`.
    #[access(WorldOnly)]
    fn level_fluid_flow(&self, level: LevelRef, pos: [i32; 3]) -> Option<Vec3>;
    /// Side: both.
    /// The supplied state's block-local outline, collision or visual boxes at `pos`,
    /// with an empty context (`BlockState.getShape` / `getCollisionShape` / `getVisualShape`).
    /// The state need not be the block stored there; level-dependent shapes
    /// still read the real level. Pass `block_state(host, pos)` to query the
    /// state at that position. Interaction, occlusion and support shapes
    /// are not exposed. On a client it reads the level it shows or a viewed level,
    /// with the client's own copy of the blocks. Returns None for an unknown state,
    /// a stale handle or a closed level. Collision errors return no boxes.
    #[access(WorldOnly)]
    fn level_block_shape(
        &self,
        level: LevelRef,
        state: BlockState,
        pos: [i32; 3],
        kind: BlockShapeKind,
    ) -> Option<Vec<[f64; 6]>>;
    /// Side: both. Clip a ray against collider, outline or visual shapes and optional fluids,
    /// with an empty collision context (`BlockGetter.clip`). A miss answers the miss hit;
    /// a stale level, a non-finite ray or a ray entering an unloaded column answers None.
    /// Works on viewed client levels.
    #[access(WorldOnly)]
    fn level_clip(
        &self,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
    ) -> Option<ClipHit>;
    /// Side: both. Clip a ray against collider, outline or visual shapes and optional fluids,
    /// under `context` (`BlockGetter.clip`). Returns `Hit`, `Miss` (out-of-height cells in
    /// loaded columns read as air), `Unloaded { at }` at the first unloaded column, or a
    /// `ClipError` if the level is stale, coordinates are non-finite or shape evaluation fails.
    /// Works on viewed client levels.
    #[access(WorldOnly)]
    fn level_clip_typed(
        &self,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
        context: CollisionContext,
    ) -> Result<ClipOutcome, ClipError>;
    /// Side: both.
    /// Face support in an open server level or a client own/viewed level, including live block
    /// entities for dynamic shapes. Loads no chunks; None for stale/closed levels, unloaded or
    /// out-of-height positions, unsupported states, or shape query errors.
    #[access(WorldOnly)]
    fn level_block_face_sturdy(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        face: BlockFace,
        support: SupportType,
    ) -> Option<bool>;
    /// Side: both.
    /// `FireBlock.getIgniteOdds` and `getBurnOdds` (NeoForge's
    /// `IBlockExtension.getFireSpreadSpeed` and `getFlammability`) of `state` at `pos`,
    /// asked from its side `face`: the `(ignite, burn)` pair the game uses for fire
    /// spread, burning out and fire placement. Resolved through the same priority chain
    /// as fire: the block's `fire_odds` parts on an authoritative server, then the
    /// world's `neoforge:flammable` data map, then vanilla's table; a waterlogged state
    /// is `(0, 0)`. On a client, predicts from the loaded level without asking
    /// server-side parts.
    /// Returns [`LevelReadError::Stale`] for a gone or reopened level, and
    /// [`LevelReadError::Unavailable`] for an unknown state, an unloaded or
    /// out-of-height position, a nested query, or a client before login.
    #[access(WorldOnly)]
    fn level_fire_odds(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
        face: Direction,
    ) -> Result<(i32, i32), LevelReadError>;
    /// Side: server.
    /// How strongly the block at `pos` powers the block on its `direction` side, power it
    /// conducts included (`SignalGetter.getSignal(pos, direction)`, as a block reads its
    /// neighbour `pos` that lies `direction` from it), 0 to 15. None for another level, a stale
    /// handle or a client. Takes a shared host and opens no transaction.
    #[access(WorldOnly)]
    fn level_signal(&self, level: LevelRef, pos: [i32; 3], direction: Direction) -> Option<i32>;
    /// Side: server.
    /// The strong power alone that the block at `pos` gives that way
    /// (`SignalGetter.getDirectSignal(pos, direction)`), 0 to 15. None as for `signal`.
    #[access(WorldOnly)]
    fn level_direct_signal(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        direction: Direction,
    ) -> Option<i32>;
    /// Side: server.
    /// The strongest strong power reaching the block at `pos` from its six neighbours
    /// (`SignalGetter.getDirectSignalTo`), 0 to 15. None as for `signal`.
    #[access(WorldOnly)]
    fn level_direct_signal_to(&self, level: LevelRef, pos: [i32; 3]) -> Option<i32>;
    /// Side: server.
    /// The strongest power reaching the block at `pos` from its six neighbours
    /// (`SignalGetter.getBestNeighborSignal`, what a dispenser or a piston reads), 0 to 15.
    /// None as for `signal`.
    #[access(WorldOnly)]
    fn level_best_neighbor_signal(&self, level: LevelRef, pos: [i32; 3]) -> Option<i32>;
    /// Side: server.
    /// Whether any neighbour powers the block at `pos` (`SignalGetter.hasNeighborSignal`),
    /// asking no side past the first that does. False where `signal` is None.
    #[access(WorldOnly)]
    fn level_has_neighbor_signal(&self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: both.
    /// Dimension shape of a loaded server level, including parked levels.
    #[access(WorldOnly)]
    fn level_dimension_shape(&self, level: LevelRef) -> Option<LevelDimensionShape>;
    /// Side: both.
    /// The level's dimension type (`Level.dimensionType()` and its gameplay attributes): coordinate
    /// scale, ambient light, whether its time is fixed ([`Self::level_fixed_time`]), infiniburn,
    /// monster spawn light, sky and the gameplay switches a mod's `DimensionSettings` or a data
    /// pack sets. A level whose type neither gave
    /// fields for has the Overworld's. None for a stale handle; on a client, the level it shows.
    #[access(WorldOnly)]
    fn level_dimension_type(&self, level: LevelRef) -> Option<LevelDimensionType>;
    /// Side: both.
    /// The time of day the level holds still, in ticks, when its dimension type names one
    /// (`Registrar::dimension_fixed_time`); every clock read of the level answers it. None for a
    /// level whose clock runs and for a stale handle; on a client, for a level it doesn't show.
    #[access(WorldOnly)]
    fn level_fixed_time(&self, level: LevelRef) -> Option<i64>;
    /// Side: server.
    /// `Level.getSeaLevel`: 63 in the Overworld, 32 in the Nether, 0 in the End; for a level of the
    /// noise generator the `sea_level` of its noise settings (a data pack's too, when it replaces
    /// them), for another level the `sea_level` its `DimensionSettings` gave, else 63. It is the sea
    /// level the game uses for the level: terrain and aquifers, mob spawning and mob behaviour, rain
    /// and snow, and maps. None for a stale handle and on a client.
    #[access(WorldOnly)]
    fn level_sea_level(&self, level: LevelRef) -> Option<i32>;
    /// Side: server.
    /// The world's seed (`WorldOptions.seed`), as `/seed` shows it.
    #[access(WorldOnly)]
    fn level_seed(&self, level: LevelRef) -> Option<i64>;
    /// Side: server.
    /// A stable UUID of the level, as `World.getUID` gives (a mod can key its data by it, as
    /// stasis or portal records do). It is made the first time it is asked, written to the level's
    /// folder (`dimensions/<namespace>/<path>/uid.dat`, 16 bytes: the most then the least
    /// significant half, as Bukkit's `uid.dat`) and read from there from then on, so it stays the
    /// same across restarts and is lost with the level's folder when a runtime level is deleted.
    /// Two levels never share one. None for a stale handle, on a client, when no world folder is
    /// open (a world kept in memory), and when the file cannot be read or written.
    #[access(WorldOnly)]
    fn level_world_uid(&self, level: LevelRef) -> Option<u128>;
    /// Side: server.
    /// The chunk generator that built this level, named as `BuiltInRegistries.CHUNK_GENERATOR`
    /// names its codec: `minecraft:noise`, `minecraft:flat`, `minecraft:debug`, or the id a mod
    /// registered its generator under.
    ///
    /// Matches what the server actually built the level with, following loader precedence:
    /// a runtime level of layers or air (`RuntimeGenerator::Flat` or `RuntimeGenerator::Void`)
    /// and a superflat overworld or flat stem report `minecraft:flat`; a saved Debug overworld
    /// reports `minecraft:debug` even under a data pack's noise stem; a level built by a
    /// registered mod generator (from a stem or `replace_level_generator`) reports that
    /// generator's registered id; other vanilla levels report `minecraft:noise`.
    ///
    /// Reads active and parked server levels without loading chunks. `None` for a stale handle,
    /// before a level's generator is recorded, or on a client.
    #[access(WorldOnly)]
    fn level_generator_type(&self, level: LevelRef) -> Option<Identifier>;
    /// Side: server.
    /// The difficulty (`Level.getDifficulty`): `peaceful`, `easy`, `normal`
    /// or `hard`, as `/difficulty` names it.
    #[access(WorldOnly)]
    fn level_difficulty(&self, level: LevelRef) -> Option<&'static str>;
    /// Side: server.
    /// The local difficulty at `pos` (`ServerLevel.getCurrentDifficultyAt`), as mobs spawned
    /// there are finalized with: the world difficulty scaled by the level's age, the chunk's
    /// inhabited time and the moon (both 0 for a chunk that isn't loaded). Its
    /// `special_multiplier` is vanilla's `getSpecialMultiplier`. None for a stale handle, a level
    /// the server has not opened, or a client.
    #[access(WorldOnly)]
    fn level_local_difficulty(&self, level: LevelRef, pos: [i32; 3]) -> Option<Difficulty>;
    /// Side: server.
    /// Read a registered boolean game rule.
    #[access(WorldOnly)]
    fn level_game_rule_bool(&self, level: LevelRef, key: BoolGameRuleKey) -> Option<bool>;
    /// Side: server.
    /// Read a registered integer game rule (`GameRules.getInt`), always within the range it was
    /// declared with. None for a stale handle, a level the server has not opened, or a client.
    #[access(WorldOnly)]
    fn level_game_rule_int(&self, level: LevelRef, key: IntGameRuleKey) -> Option<i32>;
    /// Side: server.
    /// Game rule `rule` (`minecraft:keep_inventory` or `keep_inventory`), as
    /// `/gamerule` queries it: `Ok(None)` for an unknown rule. A gone/reopened level
    /// returns `Stale`; an unreadable side or phase returns `Unavailable`.
    #[access(WorldOnly)]
    fn level_game_rule(
        &self,
        level: LevelRef,
        rule: &str,
    ) -> Result<Option<GameRuleValue>, LevelReadError>;
    /// Side: server.
    /// Every game rule the world has (`GameRules`) with its current value, by `minecraft:` id
    /// (`max_minecart_speed` only with minecart improvements). A gone/reopened level
    /// returns `Stale`; an unreadable side or phase returns `Unavailable`.
    #[access(WorldOnly)]
    fn level_game_rules(
        &self,
        level: LevelRef,
    ) -> Result<Vec<(String, GameRuleValue)>, LevelReadError>;
    /// Side: both.
    /// The rain and thunder levels, each 0.0 to 1.0 (`Level.getRainLevel`,
    /// `getThunderLevel` at partial tick 1.0): both 0 in a level with no weather.
    /// Reads any open server level or the client's current synchronized level;
    /// None for a stale handle, an unavailable level or a client not logged in.
    #[access(WorldOnly)]
    fn level_weather(&self, level: LevelRef) -> Option<(f32, f32)>;
    /// Side: both.
    /// Whether it rains (`Level.isRaining`: a rain level above 0.2). Reads
    /// any open server level or the client's current synchronized level;
    /// None for a stale handle, an unavailable level or a client not logged in.
    #[access(WorldOnly)]
    fn level_is_raining(&self, level: LevelRef) -> Option<bool>;
    /// Side: server.
    /// `Level.isRainingAt(pos)` in the level a handle names, the one in place or a parked one:
    /// it rains there and `pos` is under open sky in a biome that rains. None for a stale
    /// handle, on a client, and where `pos` is not loaded or outside the world's height; a
    /// read never loads a chunk.
    #[access(WorldOnly)]
    fn level_is_raining_at(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// `LevelReader.enabledFeatures` of the level a handle names. Every level of a world shares
    /// the world's flags. None for a stale handle and on a client.
    #[access(WorldOnly)]
    fn level_enabled_features(&self, level: LevelRef) -> Option<FeatureFlags>;
    /// Side: both.
    /// Whether it thunders (`Level.isThundering`: a thunder level above 0.9).
    /// Reads any open server level or the client's current synchronized
    /// level; None for a stale handle, an unavailable level or a client not
    /// logged in.
    #[access(WorldOnly)]
    fn level_is_thundering(&self, level: LevelRef) -> Option<bool>;
    /// Side: server.
    /// The random of the server level `level` names: vanilla's `Level.random`
    /// (`level.getRandom()`), the one its explosions, block drops and other
    /// level draws use, so a mod's draws move vanilla's later ones as a Java
    /// mod's do. A parked level (the Nether while the server ticks the
    /// Overworld) answers with its own stream. This is a copy of it as it
    /// stands: draw with `LevelRef::with_random`, which stores the stream
    /// back, so the draws move the level's own. `None` on a client of a
    /// server, for a stale handle and for a level not open: the Nether and
    /// the End open on first use and stay open when their chunks unload.
    #[access(WorldOnly)]
    fn level_random(&self, level: LevelRef) -> Option<LegacyRandom>;
    /// Side: server.
    /// `Raids.get(id)`: the raid saved under `id` in the requested level, if
    /// `Raids` still holds it (a stopped raid goes at its next tick).
    #[access(WorldOnly)]
    fn level_raid(&self, level: LevelRef, id: i32) -> Option<RaidRef>;
    /// Side: server.
    /// `ServerLevel.getRaidAt(pos)`: the closest active raid whose centre is
    /// less than 96 blocks away (`Raids.getNearbyRaid`, 9216 squared).
    #[access(WorldOnly)]
    fn level_raid_at(&self, level: LevelRef, pos: [i32; 3]) -> Option<RaidRef>;
    /// Side: server.
    /// Every raid `Raids` holds, in its iteration order, stopped ones
    /// included until their next tick. None for a closed or stale level.
    #[access(WorldOnly)]
    fn level_raids(&self, level: LevelRef) -> Option<Vec<RaidRef>>;
    /// Side: server.
    /// The fluid state at `pos` of the level `level` names (`BlockGetter.getFluidState`). None
    /// for a stale handle, a chunk that isn't loaded or a `y` outside the world: a read never
    /// loads a chunk.
    #[access(WorldOnly)]
    fn level_fluid_state(&self, level: LevelRef, pos: [i32; 3]) -> Option<FluidState>;
    /// Side: both.
    /// Every loaded chunk of an open level as handles, ordered by chunk x then z: a server
    /// level in place or parked, or on a client the level it shows or one it views. None for a
    /// stale handle. Loads nothing.
    #[access(WorldOnly)]
    fn level_loaded_chunks(&self, level: LevelRef) -> Option<Vec<ChunkRef>>;
    /// Side: both.
    /// World-space block collision boxes under an empty collision context, without entities or border. Refuses a stale or nonresident level and invalid or overlarge boxes.
    /// On a client, the level it shows or a viewed one (`host.level`), each through its own
    /// world; None where the walk reaches a column the client doesn't hold.
    #[access(WorldOnly)]
    fn level_collision_boxes(&self, level: LevelRef, aabb: [f64; 6]) -> Option<Vec<[f64; 6]>>;
    /// Side: server.
    /// The world's respawn data (`LevelData.getRespawnData`): the world spawn and the way a
    /// player appearing there faces, as `/setworldspawn` sets them. Horizon keeps one world
    /// spawn, in the Overworld, so every level of a world answers the same. None on a client,
    /// for a stale handle, and before the world has chosen its spawn.
    #[access(WorldOnly)]
    fn level_respawn_data(&self, level: LevelRef) -> Option<RespawnData>;
    /// Side: server.
    /// Map `id`'s saved data (`ServerLevel.getMapData(new MapId(id))`): read from memory, or
    /// from `data/minecraft/maps/<id>.dat` when nothing has loaded it yet, without keeping it.
    /// Maps belong to the world, not to a level. None on a client, for a stale handle and for
    /// a map id nothing ever made.
    #[access(WorldOnly)]
    fn level_map_data(&self, level: LevelRef, id: i32) -> Option<MapState>;
    /// Side: both.
    /// Reads the per-map mod data entry stored under `key` on map `id`. On the server this reads
    /// from memory or `data/minecraft/maps/<id>.dat`; on a client it reads the synced copy for a
    /// map the client holds or sees framed. None for a missing map, missing key, or stale handle.
    #[access(WorldOnly)]
    fn level_map_custom_data(&self, level: LevelRef, id: i32, key: &str) -> Option<Compound>;
    /// Side: both.
    /// `BlockAndLightGetter.canSeeSky`: published sky light is 15 (false without a sky layer).
    /// Reads open server or client own/viewed levels without loading chunks; None if stale.
    #[access(WorldOnly)]
    fn level_can_see_sky(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// `LevelReader.canSeeSkyFromBelowWater`: at or above the level's sea level (`sea_level`)
    /// the same as `can_see_sky`; below it, whether the column sees the sky at sea level and
    /// every block from there down to `pos` (not counted) dampens no light or is water, lava or a
    /// bubble column. Kelp, seagrass and waterlogged blocks stop it. Natural spawning asks it
    /// (the guardian's rule), and so do mods that tell open water from caves. None for a stale
    /// handle, a position that isn't loaded and on a client.
    #[access(WorldOnly)]
    fn level_can_see_sky_from_below_water(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// Whether nothing solid lies on the segment `from`..`to`, as
    /// `LivingEntity.hasLineOfSight` clips between two eyes (`ClipContext.Block.COLLIDER`,
    /// `ClipContext.Fluid.NONE`): `clip`'s miss. Fluids, entities and the border don't block it.
    /// None as for `clip`.
    #[access(WorldOnly)]
    fn level_line_of_sight(&self, level: LevelRef, from: [f64; 3], to: [f64; 3]) -> Option<bool>;
    /// Side: both.
    /// Whether any block collision shape shares volume with `aabb` (`[min_x, min_y, min_z, max_x,
    /// max_y, max_z]`): the block half of `CollisionGetter.noCollision(aabb)`, negated. The same
    /// walk and limits as `collision_boxes`, stopping at the first shape it finds; entities and
    /// the world border are not counted. None as for `collision_boxes`.
    #[access(WorldOnly)]
    fn level_has_collisions(&self, level: LevelRef, aabb: [f64; 6]) -> Option<bool>;
    /// Side: both.
    /// Whether `aabb` is free for `entity` (`CollisionGetter.noCollision(entity, aabb)`).
    /// Before a teleport or change of pose, `level.no_collision(host, Some(entity), aabb)`
    /// checks blocks using the entity's current feet and equipment, as for scaffolding and
    /// powder snow. Boats and living shulkers can block the box unless they share the entity's
    /// root vehicle. Moving a boat or minecart also checks pushable entities. The border counts
    /// when the entity is close to it at its current position. With `None`, uses the empty
    /// block context, checks collidable entities and skips the border.
    ///
    /// The box format, walk limits and missing-column rules are those of `has_collisions`.
    /// Returns `None` also for a stale or unavailable entity or one outside this level.
    /// A client can check a viewed level with `None` while the view is open.
    #[access(WorldOnly)]
    fn level_no_collision(
        &self,
        level: LevelRef,
        entity: Option<EntityRef>,
        aabb: [f64; 6],
    ) -> Option<bool>;
    /// Side: both.
    /// The fluid's shape at `pos` (`FluidState.getShape`), as block-local boxes: none for no
    /// fluid, else one box from the floor to the fluid's height (`FluidState.getHeight`), a
    /// full block under the same fluid, else the fluid's own height (`amount / 9`). None as for
    /// `block_state`; an unloaded block above counts as no fluid there.
    #[access(WorldOnly)]
    fn level_fluid_shape(&self, level: LevelRef, pos: [i32; 3]) -> Option<Vec<[f64; 6]>>;
    /// Side: server.
    /// `Fluid.getTickDelay(level)`: the game ticks between a flow step of `fluid` at `pos` and the
    /// next. Water is 5, lava 30 (10 in the Nether, where it flows fast) and the empty fluid 0; a
    /// flowing form answers as its source. A mod's world fluid answers what it declared, as its
    /// `fluid_rules` parts change it at `pos`, floored at 1. None for a stale handle, a client,
    /// a level parked while the server ticks another, a position that isn't loaded or is outside
    /// the world, and a fluid with no world form.
    #[access(WorldOnly)]
    fn level_fluid_tick_delay(
        &self,
        level: LevelRef,
        fluid: FluidKey,
        pos: [i32; 3],
    ) -> Option<i32>;
    /// Side: both.
    /// `FluidState.getHeight(level, pos)` of the fluid at `pos`: 0 for none, a full block under
    /// the same fluid, else the fluid's own height (`amount / 9`). None as for `block_state`.
    /// An unloaded block above counts as no fluid there.
    #[access(WorldOnly)]
    fn level_fluid_height(&self, level: LevelRef, pos: [i32; 3]) -> Option<f32>;
    /// Side: both.
    /// The surface height of the fluid at `pos` that the camera's immersion test reads: a source
    /// with a block above whose underside is sturdy fills its cell (1), anything else is
    /// `fluid_height`. None as for `fluid_height`.
    #[access(WorldOnly)]
    fn level_fluid_height_for_camera(&self, level: LevelRef, pos: [i32; 3]) -> Option<f32>;
    /// Side: both.
    /// `FluidState.canBeReplacedWith(level, pos, fluid, direction)` for the fluid at `pos`: whether
    /// `fluid` flowing in `direction` takes its place. The empty fluid yields to anything, water
    /// only to a non-water fluid flowing down, lava to water once it stands 4/9 of a block high,
    /// and a mod's world fluid to nothing. False for a `fluid` with no world form. None as for
    /// `fluid_height`.
    #[access(WorldOnly)]
    fn level_fluid_can_be_replaced_with(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        fluid: FluidKey,
        direction: Direction,
    ) -> Option<bool>;
    /// Side: server.
    /// Every entity the segment from `from` to `to` passes through, nearest first: the test
    /// `ProjectileUtil.getEntityHitResult` makes on each candidate, each entity's box grown by
    /// `margin` on every side and clipped against the segment. A ray that starts inside a box
    /// does not hit that entity, as in vanilla. `exclude` (the shooter) is skipped. Vanilla's
    /// filter (`canHitEntity`, `isPickable`) is the caller's: take the first hit it accepts.
    /// Candidates are those `entities_in` finds, so spectators are not hit and the same kinds
    /// are left out. None for a negative or non-finite margin, a non-finite point, and where
    /// `entities_in` is None (a stale handle, a parked level).
    #[access(WorldOnly)]
    fn level_ray_trace_entities(
        &self,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        margin: f64,
        exclude: Option<EntityRef>,
    ) -> Option<Vec<EntityRayHit>>;
    /// Side: server.
    /// The level's natural spawning limits by category ([`SpawnLimits`]):
    /// [`SpawnLimits::VANILLA`] until a mod sets others. Reads parked levels.
    /// None on a client and for a stale handle.
    #[access(WorldOnly)]
    fn level_spawn_limits(&self, level: LevelRef) -> Option<SpawnLimits>;
    /// Side: server.
    /// Which categories the level's natural spawning may spawn ([`SpawnFlags`]):
    /// both on until a mod turns one off. Reads parked levels. None on a
    /// client and for a stale handle.
    #[access(WorldOnly)]
    fn level_spawn_flags(&self, level: LevelRef) -> Option<SpawnFlags>;
    /// Side: server.
    /// `ServerLevel.canSpawnEntitiesInChunk`: whether natural spawning may place
    /// a mob in chunk `pos` (`[x, z]`), the question it asks of every spawn
    /// position outside the chunk it started in. Horizon's answer is the one
    /// its spawner uses: the chunk is loaded. Reads parked levels and loads
    /// nothing. None on a client and for a stale handle.
    #[access(WorldOnly)]
    fn level_can_spawn_entities_in_chunk(&self, level: LevelRef, pos: [i32; 2]) -> Option<bool>;
    /// Side: server.
    /// The capability generation at `pos`: a number that changes when a provider says its
    /// answer there changed ([`LevelRef::invalidate_capabilities`]) and when the chunk of a
    /// position a provider invalidated unloads, and never comes back to a number it was while
    /// the level is open. [`BlockCapabilityCache`] compares it with the block entity and the
    /// block state there. Only the change means anything, not the number. Reads parked
    /// levels. None for a stale handle, a client, an unloaded position and one outside build
    /// height. Constant time, no allocation.
    #[access(WorldOnly)]
    fn level_capability_generation(&self, level: LevelRef, pos: [i32; 3]) -> Option<u64>;
    /// Side: server.
    /// `BlockState.isRedstoneConductor(level, pos)` for the block at `pos`: whether it passes
    /// strong power on to its neighbours (stone and soul sand do; glass, single slabs and
    /// leaves don't), answered by the game's redstone engine. The engine reads the state
    /// alone, so today a block entity's live shape is ignored: an open shulker box still
    /// conducts. None for a position that isn't loaded, and as for `signal`.
    #[access(WorldOnly)]
    fn level_is_redstone_conductor(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// `CollisionGetter.isUnobstructed(state, pos, CollisionContext.empty())`:
    /// whether no entity that blocks building overlaps the supplied state's
    /// empty-context collision shape moved to `pos`.
    ///
    /// This is the empty-context form of the obstruction test `BlockItem.canPlace`
    /// runs before placing a block (no entity is excepted, and shapes that depend on
    /// an entity context use the empty context). The state need not be the block
    /// stored at `pos`. On a valid server level an empty collision shape returns
    /// `Ok(true)`. A fake player acting for a mod has no body in the level.
    ///
    /// Counts non-removed, non-spectator entities whose `blocksBuilding` is true
    /// (players, mobs, minecarts, boats, non-marker armor stands, end crystals,
    /// primed TNT, falling blocks), testing overlap against the shape itself rather
    /// than only its bounding box. Reads active and parked server levels. Returns
    /// `Err(LevelReadError::Stale)` for a stale handle and
    /// `Err(LevelReadError::Unavailable)` on a client, when the state or its
    /// collision shape cannot be evaluated, or when the overlap join cannot be
    /// evaluated.
    #[access(WorldOnly)]
    fn level_is_unobstructed(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
    ) -> Result<bool, LevelReadError>;
    /// Side: server.
    /// Generates the chunk `chunk` (`[cx, cz]`) as the level's own generator makes a new one and
    /// returns it as sections, bottom to top over the level's build height, without touching the
    /// world: nothing is loaded, replaced or sent, and the chunk need not be loaded. The terrain is
    /// followed by decoration over the chunk's 3x3 (features may spill into the ring, which is not
    /// kept), so the result is what a chunk generated for the first time holds, minus entities and
    /// block entities. `seed` builds the level's noise generator again under another seed, as a
    /// world made with that seed would; `None` (or the level's own seed) uses the level's. A level
    /// of a mod's chunk generator or a superflat one refuses a seed of its own
    /// (`SeedUnsupported`). The work runs on the server thread, nine chunks per call, and a seed
    /// other than the level's builds the generator once and keeps the last one: ask for many chunks
    /// under the same seed in a row. Refused by `GenerateRefusal`: `Stale`, `Client`, `NotInPlace`,
    /// `NoGenerator`, `SeedUnsupported` and `Failed`.
    #[access(WorldOnly)]
    fn level_generate_chunk(
        &self,
        level: LevelRef,
        chunk: [i32; 2],
        seed: Option<i64>,
    ) -> Result<Vec<GeneratedSection>, GenerateRefusal>;
    /// Side: server.
    /// Snapshot of the End's dragon fight (`EnderDragonFight`): whether the fight is won,
    /// whether a dragon was killed before, the active respawn stage, and the alive spike
    /// crystal count. Works whether or not the dragon is alive, and while the End is parked.
    /// None for a stale handle, a client, a level other than the End, or before the fight's
    /// first tick.
    #[access(WorldOnly)]
    fn level_dragon_fight(&self, level: LevelRef) -> Option<DragonFightState>;
}
/// The handles' writes of the `levels` area, implemented by the game and reached through [`BackendMut`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait LevelsBackendMut {
    /// Side: server.
    /// Exchange two boxes of `size` blocks, from `origin` here and `destination` in
    /// another loaded level. Each origin is the lowest included corner. Call directly
    /// from `server_tick` or a global `scheduled_task`, outside a transaction. Either level may
    /// be parked. Both boxes must be resident and fit in 32,768 blocks and 64 columns
    /// of chunks each. A busy or oversized scan refuses the entire exchange.
    ///
    /// Moves block states, supported block entities with their inventories, pending
    /// block and fluid ticks with their deadlines, priorities and relative order, and
    /// supported occupants with their relative positions and passenger links.
    /// Players, split groups, open containers and unsupported state refuse the exchange.
    /// No drops, placement callbacks or neighbour updates. Each error leaves both
    /// regions unchanged. Success changes live server state immediately. Disk saves
    /// still write levels separately, so a crash between saves needs external recovery.
    #[access(WorldOnly)]
    fn level_exchange_region(
        &mut self,
        level: LevelRef,
        origin: [i32; 3],
        other: LevelRef,
        destination: [i32; 3],
        size: [i32; 3],
    ) -> Result<(), RegionExchangeError>;
    /// Side: server.
    /// Mark the half-open box `min <= pos < max` as watered (`FarmlandWaterManager.addAABBTicket`).
    /// For 5x1x5 farmland starting at [0, 64, 0], use min [0, 64, 0], max [5, 65, 5].
    /// Farmland checks tickets before its vanilla water scan; rain and water still hydrate it.
    /// The calling mod owns this ticket; overlaps are independent. Remove it when the sprinkler
    /// stops. It is also removed on owner disable and level unload, never saved: re-add in
    /// `level_load` or the block entity's load listener. Reads/writes reach parked server levels.
    /// None outside an enabled mod call, on clients, for stale/unavailable levels, empty or
    /// reversed bounds, or a box spanning more than 65,536 x/z chunks. Does not load chunks.
    #[access(WorldOnly)]
    fn level_add_water_ticket(
        &mut self,
        level: LevelRef,
        min: [i32; 3],
        max: [i32; 3],
    ) -> Option<WaterTicket>;
    /// Side: server.
    /// Remove this watered area, leaving overlapping tickets intact. Only the owning enabled
    /// mod can remove it. False if already removed, stale, unloaded, or called on a client.
    #[access(WorldOnly)]
    fn water_ticket_remove(&mut self, water_ticket: WaterTicket) -> bool;
    /// Side: server.
    /// Spawns a mob of `kind` (`minecraft:zombie`) at `pos` in the level as
    /// `EntityType.spawn` does with `reason`: the entity type creates it (its
    /// Parts and attachments with it, and `entity_constructing`), with a random
    /// yaw from the level random, then `finalize_spawn` and `finalizeSpawn`
    /// with that reason (equipment, variants, jockeys), and it joins the level
    /// (`entity_join_level`), not persistent, as a natural spawn joins. The
    /// level's spawn limits, flags and spawn rules don't apply, as they don't
    /// to `/summon`. The new mob as a handle. None, with nothing spawned, for a
    /// kind that isn't a mob, a position that isn't finite or is outside the
    /// spawnable bounds (`Level.isInSpawnableBounds`), an unloaded chunk, a
    /// stale handle, a level not in place, a client, a `finalize_spawn` that
    /// cancelled the spawn or a mob a mod kept out.
    /// Inside a transaction its join waits for the root commit, so a mod keeping the mob out is not
    /// known at the call: the handle is returned and reads stale from the commit on.
    #[access(WorldOnly)]
    fn level_spawn_mob(
        &mut self,
        level: LevelRef,
        kind: &str,
        pos: [f64; 3],
        reason: SpawnReason,
    ) -> Option<EntityRef>;
    /// Side: server.
    /// Spawns an entity of `kind` at `pos` in the level as `spawn` describes
    /// ([`EntitySpawn`]); its [`SpawnBody`] names the family, and a kind of
    /// another family answers None.
    /// - `General`: a general entity type a mod declared (`mymod:hull`, from
    ///   `declare_general_entity`), made as a mod's `new Entity(type, level)`,
    ///   `setPos` and `Level.addFreshEntity` make one: a new random UUID, the
    ///   spawn's velocity and rotation (yaw and pitch 0 for `None`), no payload
    ///   bytes at the type's declared payload version. The type creates it
    ///   (`entity_constructing`), it joins the level (`entity_join_level`, not
    ///   loaded from disk) and ticks through its `general_entity_tick` from the
    ///   level's next entity pass; a `Save` type is saved with its chunk. Its
    ///   own state goes into attachments on the returned handle, in the same
    ///   call or transaction. Any mod may spawn any declared type.
    /// - `Living`: a mob, as [`level_spawn_mob`](Self::level_spawn_mob) makes it
    ///   with the body's reason; a velocity or rotation is then set on it, as a
    ///   mod's own `setDeltaMovement` and `setYRot` after the spawn would.
    /// - `Thrown`: not backed by Horizon yet; always None with nothing spawned.
    ///
    /// The new entity as a handle. None, with nothing spawned, for a kind not
    /// of the body's family (a vanilla kind or a mob for `General`), an owner
    /// (no family spawned here keeps one yet), a velocity or rotation that
    /// isn't finite, a position that isn't finite or is outside the spawnable
    /// bounds (`Level.isInSpawnableBounds`), an unloaded chunk, a stale handle,
    /// a level not in place, a client, the entity ids exhausted, a
    /// `finalize_spawn` that cancelled a mob, or an entity a mod kept out.
    /// Inside a transaction (an `EntityPart` tick's included) its join waits for the root commit,
    /// so a mod keeping it out is not known at the call: the handle is returned and reads stale
    /// from the commit on.
    #[access(WorldOnly)]
    fn level_spawn_entity(
        &mut self,
        level: LevelRef,
        kind: &str,
        pos: [f64; 3],
        spawn: &EntitySpawn,
    ) -> Option<EntityRef>;
    /// Side: server.
    /// Sets the level's natural spawning limits ([`SpawnLimits`]), from the next
    /// spawn pass on. They hold until the world closes, while the level is
    /// parked and across its closing and opening again, and are not saved: the
    /// world opens with vanilla's, so a mod sets its own in `level_load`. Mobs
    /// already in the level stay. False, with nothing set, on a client and for
    /// a stale handle or a level that isn't open.
    #[access(WorldOnly)]
    fn level_set_spawn_limits(&mut self, level: LevelRef, limits: SpawnLimits) -> bool;
    /// Side: server.
    /// Sets one category's natural spawning limit (a [`SpawnLimits`] field) from the next
    /// spawn pass on, as `set_spawn_limits` does for all of them, with the same keeping and
    /// refusals. `MobCategory::Misc` has no limit: false, with nothing set.
    #[access(WorldOnly)]
    fn level_set_spawn_limit(&mut self, level: LevelRef, category: MobCategory, limit: u32)
    -> bool;
    /// Sets how many ticks pass between one category's natural spawn passes (Paper's
    /// `World#setTicksPerSpawns`), from the next pass on: 1 is every tick, as monsters have it,
    /// and vanilla gives creatures 400. Kept and refused as `set_spawn_limits`. False, with
    /// nothing set, for `MobCategory::Misc` (it never spawns naturally), for 0, on a client
    /// and for a stale handle or a level that isn't open.
    #[access(WorldOnly)]
    fn level_set_ticks_per_spawn(
        &mut self,
        level: LevelRef,
        category: MobCategory,
        ticks: u32,
    ) -> bool;
    /// Side: server.
    /// Sets which categories the level's natural spawning may spawn
    /// ([`SpawnFlags`]), from the next spawn pass on. Kept and refused as
    /// `set_spawn_limits`.
    #[access(WorldOnly)]
    fn level_set_spawn_flags(&mut self, level: LevelRef, flags: SpawnFlags) -> bool;
    /// Side: server.
    /// Registers `passage` in the level ([`Passage`], arismoko/horizon#3775) and numbers it. The engine
    /// tells it to every Horizon client holding its chunk ([`Passage::chunk`]) at the end of
    /// the server's tick, and to a client that gets the chunk later as the chunk is sent
    /// (`chunk_sent`); a client forgets it with the chunk. Passages are not saved and a
    /// datapack reload does not bring them back: they hold until `remove_passage`, the
    /// level's close or the world's, so a mod registers its own again in `level_load`. An
    /// id is never given again while the game runs. A level holds 256 at most and a chunk 8.
    /// A passage removed before the tick's end is never told. Refused with nothing
    /// registered for a stale handle, a client, a passage that isn't a finite rectangle
    /// with unit axes at a right angle and sides above 0 and at most 32 blocks, one with a
    /// corner past vanilla's position limits, a full level or chunk, and once every id was
    /// given.
    #[access(WorldOnly)]
    fn level_register_passage(
        &mut self,
        level: LevelRef,
        passage: Passage,
    ) -> Result<PassageId, PassageRegistrationError>;
    /// Side: server.
    /// Removes the level's passage `id`: the clients that were told of it are told it is
    /// gone at the end of the server's tick. True when it was registered in this level.
    /// False for another level's or an unknown id, a stale handle and a client.
    #[access(WorldOnly)]
    fn level_remove_passage(&mut self, level: LevelRef, id: PassageId) -> bool;
    /// Side: server.
    /// `/forceload add` or `remove` of one chunk (`ServerLevel.setChunkForced`):
    /// true when the forced set changed. A forced chunk is kept loaded and
    /// entity ticking, saved with the level, and the level keeps ticking
    /// without a player. This is the world's own `/forceload` state, not a
    /// ticket the mod owns: the chunk stays forced across restarts, and after
    /// the mod is unloaded or removed, until `set_forced(false)` or
    /// `/forceload remove` clears it. Unlike vanilla, the chunk is not loaded before
    /// this returns: it loads over the next ticks, as after `/forceload`.
    /// False for a stale handle, on a client, and for a level the server
    /// has not opened.
    #[access(WorldOnly)]
    fn chunk_set_forced(&mut self, chunk: ChunkRef, forced: bool) -> bool;
    /// Side: server.
    /// The chunk ticket of `controller` for `owner` on `chunk`
    /// (`TicketController.forceChunk`): true when the controller's tickets
    /// changed. The controller must be the calling mod's own.
    /// A chunk stays forced, entity ticking and saved, and its level keeps
    /// ticking, while any ticket or `/forceload` holds it. With
    /// `natural_spawning` the chunk joins the spawning chunks (inhabited
    /// time, thunder, a spawn attempt) while it lies in the spawning area of a
    /// player (`ChunkMap.collectSpawningChunks`); the local mob cap still lets
    /// mobs spawn only with a non-spectator within 128 blocks. One
    /// owner holds a plain and a natural-spawning ticket on a chunk apart. Tickets are
    /// scoped by (controller, owner, chunk), so two owners in one chunk, or
    /// two controllers, release separately. They are saved in
    /// `data/horizon/mod_chunk_tickets.dat` under the controller's id; when
    /// the world loads, those of a controller no loaded mod registers stay
    /// in the file and force nothing. False outside a mod's hook, for another mod's controller, on
    /// a client, for a chunk outside the world and for a level the server has
    /// not opened.
    #[access(WorldOnly)]
    fn chunk_set_mod_forced(
        &mut self,
        chunk: ChunkRef,
        controller: TicketController,
        owner: TicketOwner,
        forced: bool,
        natural_spawning: bool,
    ) -> bool;
    /// Side: server.
    /// Hold or release a runtime-only ticket of `controller` on this chunk for
    /// `operation`, an id the mod picks (a teleport search, say): true when the
    /// controller's tickets changed. It holds the chunk as `chunk_set_mod_forced`
    /// does, with the same refusals, and is scoped by (controller, operation,
    /// chunk, natural_spawning). It is never saved, never handed to
    /// `validate_tickets` and never listed by `mod_forced_chunks`; it ends when
    /// the level closes.
    #[access(WorldOnly)]
    fn chunk_set_transient_forced(
        &mut self,
        chunk: ChunkRef,
        controller: TicketController,
        operation: u128,
        forced: bool,
        natural_spawning: bool,
    ) -> bool;
    /// Side: server.
    /// `chunk_set_transient_forced` with natural spawning, for the chunk loader `loader` at a
    /// block of this chunk: true when the controller's tickets changed. See [`ChunkLoader`] for
    /// what a dedicated server does with a compact controller's ticket. A saved ticket whose
    /// owner is a block in its chunk is a loader without this call, with monsters spawning. A
    /// block outside the chunk counts as none. Release with `forced` false, or with
    /// `chunk_set_transient_forced` and `natural_spawning` true. A ticket already held keeps its
    /// loader: release it to change one.
    #[access(WorldOnly)]
    fn chunk_set_transient_loader(
        &mut self,
        chunk: ChunkRef,
        controller: TicketController,
        operation: u128,
        loader: ChunkLoader,
        forced: bool,
    ) -> bool;
    /// Side: server.
    /// The state `block` would take if placed with `context` (`Block.getStateForPlacement`),
    /// without writing the level, notifying neighbours, loading chunks, advancing the level
    /// random or scheduling live ticks. Uses `context` as written (without item placement's
    /// survival, obstruction or permission checks), and runs `state_for_placement` Parts with
    /// the queried block's default state. Random properties such as a growing plant's age
    /// use a seed-zero scratch generator and may differ from a subsequent placement.
    ///
    /// - `Err(LevelReadError::Stale)`: the level handle is stale or the level has closed.
    /// - `Err(LevelReadError::Unavailable)`: called on a client, outside the World phase, for a
    ///   parked level rather than the level in play, or the candidate cannot be represented as a
    ///   mod API state.
    /// - `Ok(None)`: vanilla returns `null`, a Part returns `Some(None)`, `block` or a supplied
    ///   `context.item` key is unknown (`None` means an empty hand), `context.pos` is unloaded
    ///   or outside the dimension's logical build bounds, or `context.hit`, `context.yaw` or
    ///   `context.pitch` is non-finite.
    #[access(WorldOnly)]
    fn level_state_for_placement(
        &mut self,
        level: LevelRef,
        block: BlockKey,
        context: &PlacementContext,
    ) -> Result<Option<BlockState>, LevelReadError>;
    /// Side: server.
    /// Set a block (`Level.setBlock`). Stale/unavailable levels and invalid states return
    /// typed errors without mutation. Ok(false) means vanilla refused an unchanged,
    /// unloaded or out-of-height write. Notification follows the supplied update flags.
    /// An opted-in water cauldron's level or replacement, and filling an empty cauldron
    /// into that holder, join the current storage transaction, if any.
    #[access(WorldOnly)]
    fn level_set_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
        flags: BlockUpdateFlags,
    ) -> Result<bool, LevelWriteError>;
    /// Side: server.
    /// Run `Block.setPlacedBy` for the block standing at `pos`, with no placer and an optional
    /// read-only `stack`: runs vanilla's `setPlacedBy` work (such as companion blocks, scheduled
    /// ticks, command-block defaults, the dried ghast place sound, or jukebox record state) and
    /// then dispatches `BlockPart::set_placed_by` for the
    /// block at `pos`. Does not notify `ItemPart::on_block_placed_by`. Writes the block part
    /// makes through the `ServerHost` join the active transaction, if any. Returns `Ok(true)`
    /// when `setPlacedBy` ran; `Ok(false)` for a stale or parked handle, a client, or an
    /// unloaded or out-of-height position.
    #[access(WorldOnly)]
    fn level_set_placed_by(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        stack: Option<&ItemStack>,
    ) -> Result<bool, StackWriteError>;
    /// Side: server.
    /// Writes `state` at `pos` on the level in place with a placement's flags
    /// (`NEIGHBORS | CLIENTS`, plus `KNOWN_SHAPE` when `update_neighbour_shapes` is false;
    /// without it the neighbours' shapes update, so fences, walls and stairs connect) and then
    /// runs `Block.setPlacedBy` with no player (a bed places its head, a door its upper half,
    /// a tall plant its top). Nothing else of vanilla's `BlockItem.place` runs: no survival,
    /// obstruction, permission or protection checks, no sound, no game event and no item used.
    /// Shares its flags and `setPlacedBy` step with `PlayerRef::place_block`.
    /// Stale/unavailable levels and invalid states return typed errors without mutation;
    /// `Ok(false)` means the write was refused (unchanged, unloaded, out of height or locked)
    /// and `setPlacedBy` did not run.
    #[access(WorldOnly)]
    fn level_place_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
        update_neighbour_shapes: bool,
    ) -> Result<bool, LevelWriteError>;
    /// Side: server.
    /// Play the particles and sound of a block of `state` breaking at `pos` on the level in
    /// place (`Level.levelEvent(null, 2001, pos, Block.getId(state))`), with the state id
    /// resolved inside the game. Nothing is written; `level_event` keeps taking raw event data
    /// for other events. Stale/unavailable levels and invalid states return typed errors.
    #[access(WorldOnly)]
    fn level_block_break_effect(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
    ) -> Result<(), LevelWriteError>;
    /// Side: server.
    /// Remove a block in place (`Level.removeBlock`), preserving its fluid.
    #[access(WorldOnly)]
    fn level_remove_block(&mut self, level: LevelRef, pos: [i32; 3], moved: bool) -> bool;
    /// Side: server.
    /// Remove the block entity at `pos` and keep its block (`Level.removeBlockEntity`). What
    /// it stores (a chest's items, a sign's text) is discarded for good once the removal is
    /// committed: nothing drops into the world, no neighbour is updated, and the block state
    /// stays as it is. An open transaction puts it back on abort. True when one was removed;
    /// false off the level in place, for a position that isn't loaded and for one without a
    /// block entity, or with one out for its own tick.
    #[access(WorldOnly)]
    fn level_remove_block_entity(&mut self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Check the block light at `pos` again (`LevelLightEngine.checkBlock`), at the level's
    /// next light update, as an edit there is checked; checking the same position again before
    /// then queues nothing. A block declaring `dynamic_light` is asked `light_emission` again
    /// first: the light engine never asks on its own, so a part whose answer reads more than
    /// the block's state (the block below, the depth) calls this when that changes. Clients take the new light from the server's light update and ask
    /// their own parts again. False, with nothing queued, off the level in place, for a stale
    /// handle, on a client and for a position that isn't loaded.
    #[access(WorldOnly)]
    fn level_check_light(&mut self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Tells kept capabilities at `pos` that a provider's answer there changed with no change
    /// of block or block entity (NeoForge's `invalidateCapabilities`), such as a machine whose
    /// side configuration changed: the capability generation there moves on
    /// ([`LevelRef::capability_generation`]), so a [`BlockCapabilityCache`] there looks again
    /// at its next `get`. Inside a transaction it happens at the root commit, and an aborted
    /// one changes nothing. Block and block entity changes, chunk unloads and mod switches
    /// need no call: the cache sees them itself. False, with nothing changed, off the level in
    /// place, for a stale handle, on a client and for a position that isn't loaded.
    #[access(WorldOnly)]
    fn level_invalidate_capabilities(&mut self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Apply one brush stroke to the brushable block entity at `pos` on `face`
    /// (`BrushableBlockEntity.brush`), crediting `player` when given (advancement trigger and
    /// `loot_drops`) and passing `tool` (`None` is an empty hand) without wearing or requiring a
    /// brush item. The first stroke latches `face`, unpacks any loot table, enforces the 10-tick
    /// cooldown, advances `dusted` across thresholds (`0->0`, `1..=2->1`, `3..=5->2`, `6..=9->3`),
    /// and on stroke 10 drops the item on the latched face, emits level event `3008`, and turns
    /// the block into its sand or gravel. Returns `true` only on the completing stroke.
    /// Returns `false` with nothing changed for a non-brushable block, a stale/dead/foreign-level
    /// player, a stale or parked level, a client, an unloaded or out-of-height position, or an
    /// open transaction.
    #[access(WorldOnly)]
    fn level_brush_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        face: Direction,
        player: Option<PlayerRef>,
        tool: Option<&ItemStack>,
    ) -> bool;
    /// Side: server.
    /// Destroy a block in the level in place (`Level.destroyBlock`), optionally dropping
    /// resources with `tool` (None is an empty hand). With `collect`, return the dropped
    /// stacks without spawning their item entities; otherwise return an empty list after
    /// spawning them. The one level drop path runs loot, block-drop hooks and experience
    /// once, in vanilla's random order. `drop` false suppresses resources entirely.
    /// None means nothing broke: air, a refused write, a stale handle, a client, an
    /// unloaded/out-of-height position, or a parked level.
    #[access(WorldOnly)]
    fn level_destroy_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        drop: bool,
        tool: Option<&ItemStack>,
        collect: bool,
    ) -> Result<Option<Vec<ItemStack>>, StackWriteError>;
    /// Side: server.
    /// `level_destroy_block` with `breaker` as the breaking entity
    /// (`Level.destroyBlock(pos, dropResources, entity)`): when given, `breaker` reaches
    /// `block_drops` (`breaker_entity`), the enchanted block loot hook (`entity`, the
    /// roll's `THIS_ENTITY`) and the `minecraft:block_destroy` game event (neighbour
    /// updates it cascades stay sourceless, as in vanilla). Loot tables themselves see
    /// `THIS_ENTITY` only as set, never which entity it is. A stale breaker, or one not
    /// resident in this level, refuses with None and changes nothing.
    #[access(WorldOnly)]
    fn level_destroy_block_with_entity(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        drop: bool,
        breaker: Option<EntityRef>,
        tool: Option<&ItemStack>,
        collect: bool,
    ) -> Result<Option<Vec<ItemStack>>, StackWriteError>;
    /// Side: server.
    /// `LevelData.setRespawnData(RespawnData.of(..))`, as `/setworldspawn` does: the world spawn
    /// moves to `pos`, facing `yaw` (wrapped to -180..180) and `pitch` (clamped to -90..90), a
    /// player whose own respawn point was the old world spawn follows it, and `spawn_change`
    /// fires. Only the Overworld's handle, where Horizon keeps the world spawn. False for
    /// another level, a stale handle, a client, a non-finite angle and a position outside the
    /// spawnable bounds.
    #[access(WorldOnly)]
    fn level_set_respawn_data(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        yaw: f32,
        pitch: f32,
    ) -> bool;
    /// Side: server.
    /// Sets the time of the level's own clock (its dimension type's `default_clock`, the one
    /// `level_clock_time` reads) to `time` ticks, as `/time set <time>` run in that level does:
    /// `time_skip` (cause `mod`) fires first and a mod can keep the old time, and the clock's
    /// fraction of a tick restarts. Players see the new time with the next time sync. A time
    /// the clock already shows is true and changes nothing. False for a negative time, a level
    /// without a default clock, a stale handle, a client, and when a mod kept the old time.
    #[access(WorldOnly)]
    fn level_set_clock_time(&mut self, level: LevelRef, time: i64) -> bool;
    /// Side: server.
    /// Sets game rule `rule` (`minecraft:keep_inventory` or `keep_inventory`) to `value`, as
    /// `/gamerule <rule> <value>` does (`GameRules.set` and `MinecraftServer.onGameRuleChanged`):
    /// the world follows it (`advance_time` freezes the clocks), `game_rule_changed` fires with
    /// no actor, and the players' clients get the rules they show. The rules are the world's,
    /// so any open level's handle sets them. True also when the rule already had the value.
    /// False for an unknown rule, a value of the other kind or outside the rule's range, a
    /// stale handle and a client.
    #[access(WorldOnly)]
    fn level_set_game_rule(&mut self, level: LevelRef, rule: &str, value: GameRuleValue) -> bool;
    /// Side: server.
    /// Repaint map `id` with `colors` (128 by 128 colour ids, row by row), pixel by pixel as
    /// `MapItemSavedData.setColor` does: each changed pixel marks the map to save, to redraw and
    /// to send to the players carrying or framing it. True when a pixel changed. False for
    /// another length, a stale handle, a client and a map id nothing made.
    #[access(WorldOnly)]
    fn level_set_map_data(&mut self, level: LevelRef, id: i32, colors: &[u8]) -> bool;
    /// Side: server.
    /// `MapItemSavedData.setLocked` (Paper's `MapView#setLocked`): map `id`'s locked flag becomes
    /// `locked`, a locked map no longer reveals the world when it is drawn. The pixels stay, the
    /// map saves with the next save, and the players' copies get the flag with their next update
    /// of the map, as vanilla. True also when the flag already had the value. False for a stale
    /// handle, a client and a map id nothing made.
    #[access(WorldOnly)]
    fn level_set_map_locked(&mut self, level: LevelRef, id: i32, locked: bool) -> bool;
    /// Side: server.
    /// Writes or removes (`None`) a per-map mod data compound under `key` on map `id`. The
    /// entry is persisted in `data/minecraft/maps/<id>.dat` and synced to every player holding or
    /// framing the map. False for an empty key, a stale handle, a client, or a map id nothing made.
    #[access(WorldOnly)]
    fn level_set_map_custom_data(
        &mut self,
        level: LevelRef,
        id: i32,
        key: &str,
        data: Option<Compound>,
    ) -> bool;
    /// Side: server.
    /// `Bukkit.createMap(world)` / `MapItem.create`: a new unlocked map in the level's dimension,
    /// centred on `center` (`[x, z]`, kept as given, not snapped to the map grid as `createFresh`
    /// snaps it), at `scale` (0 to 4) and with `colors` (128 by 128 colour ids, row by row). Its
    /// markers are on and it saves with the next save. Returns the new map id. None for a scale
    /// over 4, another colour length, a stale handle and a client.
    #[access(WorldOnly)]
    fn level_new_map(
        &mut self,
        level: LevelRef,
        center: [i32; 2],
        scale: u8,
        colors: &[u8],
    ) -> Option<i32>;
    /// Side: server.
    /// Schedule `block` at `pos` in `delay` game ticks at normal priority
    /// (`Level.scheduleTick`). Even a zero delay waits for the scheduled tick pass.
    /// A duplicate keeps the original deadline and returns true. The block must still
    /// match when the tick runs. In a transaction the request waits for root commit.
    /// False for an unknown block, a stale or parked level, a client, a refused write
    /// or a position outside the build height or without a loaded tick queue.
    #[access(WorldOnly)]
    fn level_schedule_block_tick(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        block: BlockKey,
        delay: i32,
    ) -> bool;
    /// Side: server.
    /// Schedule `fluid` at `pos` in `delay` game ticks at normal priority, under the
    /// same rules as `schedule_block_tick`. Source and flowing forms share a tick.
    /// False for an unknown fluid or one with no world form.
    #[access(WorldOnly)]
    fn level_schedule_fluid_tick(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        fluid: FluidKey,
        delay: i32,
    ) -> bool;
    /// Side: server.
    /// Run the block at `pos`'s scheduled tick now (`ServerLevel.tickBlock`): the path a due
    /// tick from the queue takes, the block's part first, else `BlockState.tick`, with the same
    /// random draws and level events. The queue is not read or changed; `schedule_block_tick`
    /// queues one. False for a refused write, a stale or parked handle, a client and an
    /// unloaded or out-of-height position.
    #[access(WorldOnly)]
    fn level_block_tick(&mut self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Start reading the saved chunk `pos` of the level in place from its region file, without
    /// loading it, ticketing it or generating anything: the read and the decoding run on a worker
    /// thread, so the server tick never waits for the disk. Returns the id of the read, to ask
    /// about with `saved_chunk_state` and take with `saved_chunk_take`; a read nobody takes within
    /// 600 seconds is dropped. At most 256 reads wait at once. A chunk that is loaded right now
    /// is read from the save too, so it may be older than the live one: use `chunk_sections` for it.
    /// None for a stale handle, a level other than the one in place, a client, a chunk outside the
    /// world and a full queue.
    #[access(WorldOnly)]
    fn level_read_saved_chunk(&mut self, level: LevelRef, pos: [i32; 2]) -> Option<u64>;
    /// Side: server.
    /// The sections of a read that is `Ready`, bottom to top as `chunk_sections` gives them, and
    /// forget the read. A `Missing` read is forgotten too and gives None, as does any id that
    /// is pending, was never given, was taken, or expired.
    #[access(WorldOnly)]
    fn level_saved_chunk_take(&mut self, level: LevelRef, read: u64) -> Option<Vec<SectionData>>;
    /// Side: server.
    /// Erase the saved chunks `chunks` (chunk x, z) of the level in place from the world: their
    /// region records, entity records and points of interest, queued for the region writer as a
    /// save is, so later reads see them gone at once. Chunks that are loaded now, held by a ticket
    /// or forced are left alone, as are those outside the world: the count says how many were
    /// erased, and a mod retries the rest once they unload. Chunks that were never saved count
    /// as erased. A later visit generates them again. At most 4096 chunks per call.
    /// None for a stale handle, a level other than the one in place, a client, and too long a list.
    #[access(WorldOnly)]
    fn level_delete_chunks(&mut self, level: LevelRef, chunks: &[(i32, i32)]) -> Option<usize>;
    /// Side: server.
    /// `level_delete_chunks` that first copies every region, entity and point-of-interest file
    /// holding one of the chunks into `backups/delete_chunks/<unix seconds>/` of the level's
    /// folder, after waiting for the region writer to finish what it has queued, so the copy
    /// holds the chunks' last saves. Nothing is erased unless the copy worked. The wait and the
    /// copy run on the server tick: they take as long as the files are big, so erase in
    /// pieces. Only the files of regions that hold a chunk to erase are copied, at most 32
    /// regions a call. Returns what `level_delete_chunks` does, and None also for a copy that
    /// failed and for more regions than that.
    #[access(WorldOnly)]
    fn level_delete_chunks_with_backup(
        &mut self,
        level: LevelRef,
        chunks: &[(i32, i32)],
    ) -> Option<usize>;
    /// Side: server.
    /// Ask for the chunk `pos` of a level to be loaded and held for the calling mod, without
    /// sending it to any player: a ticket of `controller` (the mod's own, as
    /// `chunk_set_transient_forced` takes) that lasts until `chunk_request_ticket_release` or the end of
    /// the level, and is never saved. The chunk loads over the next ticks; ask with
    /// `chunk_request_ticket_state`. With `generate` false only a chunk the save already holds as a
    /// finished chunk is requested: for any other the request answers `Absent` and holds
    /// nothing (the save is checked with one chunk read, on the tick). With `generate` true a
    /// chunk the save lacks is generated as a visit would. Works for the level in place and
    /// for a parked, open level; a level the server has not opened is not opened. At most 1024
    /// requests wait at once. None for a stale handle, a controller that is not the mod's own,
    /// a client, a chunk outside the world, a level not open and a full table.
    #[access(WorldOnly)]
    fn level_request_chunk(
        &mut self,
        level: LevelRef,
        pos: [i32; 2],
        controller: TicketController,
        generate: bool,
    ) -> Option<ChunkRequestTicket>;
    /// Side: server.
    /// Give back a chunk request: the chunk is no longer held for it. True when the request was
    /// live. False for a stale handle, a request already released and another mod's request.
    #[access(WorldOnly)]
    fn chunk_request_ticket_release(&mut self, chunk_request_ticket: ChunkRequestTicket) -> bool;
    /// Side: server.
    /// **Blocks the server tick until the chunk `pos` (`[cx, cz]`) is loaded or generated to
    /// `FULL` status (resident and lit)** (`Level.getChunk(x, z)` /
    /// `ServerChunkCache.getChunk(x, z, ChunkStatus.FULL, true)`). Works in any open server
    /// level, in place or parked, without switching the acting level. Places a short-lived
    /// `UNKNOWN` ticket (timeout 1 tick) so the column stays resident through the next chunk
    /// tick before unloading if nothing else holds it; no forced chunk is created and nothing
    /// is saved. Fires `chunk_load` for any newly loaded columns while they are resident and
    /// before returning. To light the column, its 3x3 neighbours finish too; only `pos` keeps
    /// the ticket and the 8 neighbours unload on the next sweep. Returns `true` once the
    /// column is resident and lit (at once if already `FULL`), or `false` for a stale handle,
    /// a client, an unopened level, a chunk past `ChunkPos.isValid` (`±2_097_061`), or a
    /// column that cannot finish while streaming is paused or generation is aborted or failed.
    #[access(WorldOnly)]
    fn level_load_chunk(&mut self, level: LevelRef, pos: [i32; 2]) -> bool;
    /// Side: server.
    /// The state the block at `pos` takes when its neighbour in `direction` becomes `neighbour`
    /// (`BlockState.updateShape` with the neighbour's position, as `Level.setBlock` runs it): fences
    /// and walls connect, stairs reshape, a plant without support turns to air. Nothing is written:
    /// the mod places the result with `level_set_block`. Ticks the block asks for are queued.
    /// None for a stale or parked handle, a client, an unloaded or out-of-height position and a
    /// `neighbour` that is no block state.
    #[access(WorldOnly)]
    fn level_update_shape(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        direction: Direction,
        neighbour: BlockState,
    ) -> Option<BlockState>;
    /// Side: server.
    /// The state the block at `pos` takes when it looks at all six neighbours as they are
    /// (`Block.updateFromNeighbourShapes`, which a placement runs before it writes). Nothing is
    /// written. None as for `level_update_shape`.
    #[access(WorldOnly)]
    fn level_update_from_neighbour_shapes(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<BlockState>;
    /// Side: server.
    /// The state `state` takes at `pos` when it looks at all six neighbours as they are
    /// (`Block.updateFromNeighbourShapes`, which a placement runs before it writes: fence
    /// connections, stair corners). Nothing is written; ticks neighbour shapes ask for are
    /// queued as vanilla queues them. Stale/unavailable levels and invalid states return
    /// typed errors; an unloaded, out-of-height or locked position returns `state` unchanged
    /// without queuing ticks.
    #[access(WorldOnly)]
    fn level_update_from_neighbour_shapes_typed(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
    ) -> Result<BlockState, LevelWriteError>;
    /// Side: server.
    /// Ask for the level to be saved: its level data, chunks and entities, as the autosave and
    /// `/save-all` save a level, with its chunks on disk when it ends. The save runs at the start
    /// of the next server tick, not inside the call, which may be in a hook of the very tick that
    /// is saving; a level asked for twice before then is saved once. True when the request was
    /// taken: the call cannot tell whether the save worked. `level_save` fires with the level's
    /// dimension once it was written; a save that fails fires nothing and is logged. False for a
    /// stale handle and on a client.
    #[access(WorldOnly)]
    fn level_request_save(&mut self, level: LevelRef) -> bool;
    /// Side: server.
    /// Moves the world border's centre (`WorldBorder.setCenter`), as `/worldborder center`
    /// does. Each level keeps its own border, so this moves it for that level; the
    /// players see it after the next sync. The centre it already has is true, with nothing
    /// heard. False for a centre that isn't finite or lies past 2.9999984E7 on x or z, a call
    /// from inside `world_border_center_changed`, a stale handle, a level the server has not
    /// opened or a client.
    #[access(WorldOnly)]
    fn level_set_world_border_center(&mut self, level: LevelRef, center: [f64; 2]) -> bool;
    /// Side: server.
    /// Sets the world border's size, as `/worldborder set`: at once when `ticks` is 0
    /// (`setSize`), otherwise growing or shrinking in a straight line over `ticks` game ticks
    /// from its size now (`lerpSizeBetween`). The handle level's own border. A still
    /// border set to the size it has at once is true, with nothing heard. False for a size
    /// outside 1 to 5.9999968E7, a negative `ticks`, a call from inside
    /// `world_border_bounds_changed`, a stale handle, a level the server has not opened or a
    /// client.
    #[access(WorldOnly)]
    fn level_set_world_border_size(&mut self, level: LevelRef, size: f64, ticks: i64) -> bool;
    /// Side: server.
    /// The world border's damage (`setDamagePerBlock`, `setSafeZone`), as `/worldborder
    /// damage amount` and `buffer`: a player outside the border and past `safe_zone` blocks
    /// takes `per_block` damage for each block beyond it. False for a value that is
    /// negative or not finite, a stale handle, a level the server has not opened or a client.
    #[access(WorldOnly)]
    fn level_set_world_border_damage(
        &mut self,
        level: LevelRef,
        per_block: f64,
        safe_zone: f64,
    ) -> bool;
    /// Side: server.
    /// The world border's warning (`setWarningBlocks`, `setWarningTime`), as `/worldborder
    /// warning distance` and `time`: a player's screen tints red within `distance` blocks of
    /// the border, or when a shrinking border will reach them within `ticks` game ticks.
    /// False for a negative value, a stale handle, a level the server has not opened or a
    /// client.
    #[access(WorldOnly)]
    fn level_set_world_border_warning(
        &mut self,
        level: LevelRef,
        distance: i32,
        ticks: i32,
    ) -> bool;
    /// Side: server.
    /// Sets the weather as `/weather` does (`ServerLevel.setWeatherParameters`): clear for
    /// `clear_ticks`, or raining (and thundering) for `weather_ticks`, after which the
    /// weather cycle goes on as usual. Rain and thunder then fade in or out as vanilla's do;
    /// `set_weather_levels` sets their strength at once. The `weather_change` hook may cancel
    /// all of it and `thunder_change` the thunder. The players see it after the next sync.
    /// False for a negative time, a call from inside `weather_change` or `thunder_change`, a
    /// parked level, a stale handle or a client.
    #[access(WorldOnly)]
    fn level_set_weather(
        &mut self,
        level: LevelRef,
        clear_ticks: i32,
        weather_ticks: i32,
        raining: bool,
        thundering: bool,
    ) -> bool;
    /// Side: server.
    /// How strong the rain and thunder are now (`Level.setRainLevel`, `setThunderLevel`),
    /// each clamped to 0 to 1 and set without fading. They still drift toward the weather
    /// the level has (`set_weather`) by 0.01 a tick, as vanilla's do. False for a value that
    /// isn't finite, a parked level, a stale handle or a client.
    #[access(WorldOnly)]
    fn level_set_weather_levels(&mut self, level: LevelRef, rain: f32, thunder: f32) -> bool;
    /// Side: server.
    /// Random-tick `pos` now, as `ServerLevel.tickChunk` does for a position it picked: the
    /// block's `randomTick` when it ticks randomly (its part first), then lava's fluid random
    /// tick, with the same random draws and level events. False as for `block_tick`.
    #[access(WorldOnly)]
    fn level_block_random_tick(&mut self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Run the flow step of the fluid at `pos` now (`FluidState.tick`, which `ServerLevel.tickFluid`
    /// calls for a due fluid tick): the fluid levels, spreads and schedules its next step with
    /// the same random draws, hooks and level events as a queued one. Ticking the empty fluid does
    /// nothing. The queue is not read or changed; `schedule_fluid_tick` queues one. False for a
    /// refused write, a stale or parked handle, a client and an unloaded or out-of-height
    /// position.
    #[access(WorldOnly)]
    fn level_fluid_tick(&mut self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// `ServerLevel.findLightningTargetAround`: the closest lightning rod near the column at
    /// `pos`'s `x` and `z`, else a living entity under open sky within 3 blocks of it, picked
    /// with the level random as vanilla does (so this moves later draws), else the top of the
    /// column. Strikes nothing. None for a refused level, a stale or parked handle, a client and
    /// an unloaded column.
    #[access(WorldOnly)]
    fn level_lightning_target(&mut self, level: LevelRef, pos: [i32; 3]) -> Option<[i32; 3]>;
    /// Side: server.
    /// What the block at `pos` would drop (`Block.getDrops(state, level, pos, blockEntity,
    /// entity, tool)`), without breaking it or spawning anything: its loot table rolled with
    /// `tool` (None is an empty hand) and `entity` as the breaker, with what its block entity
    /// copies into the drops (a shulker box's contents, a banner's patterns, a pot's sherds).
    /// The roll draws from the table's random sequence, else the level random, as vanilla's
    /// does, so it moves later draws: that is why this is a write. No `block_drops` event,
    /// item entity or experience: that is `destroy_block`. None for a refused write, a stale or
    /// parked handle, a client, an unloaded or out-of-height position, and a stale `entity`.
    #[access(WorldOnly)]
    fn level_block_drops(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        tool: Option<&ItemStack>,
        entity: Option<EntityRef>,
    ) -> Result<Option<Vec<ItemStack>>, StackWriteError>;
    /// Side: server.
    /// One roll of the loot table `table` (`mymod:sifting/gravel`, the world's data packs
    /// merged), handed back instead of dropped: `LootTable.getRandomItems(LootParams)` with
    /// `origin` as ORIGIN, `tool` as TOOL when given and `entity` as THIS_ENTITY when given,
    /// the context `/loot … fish <table> <pos> <tool>` gives. The roll draws from the table's
    /// random sequence, else the level random, as vanilla's does, so it moves later draws: that
    /// is why this is a write. The stacks come split to their stack sizes, empties left out.
    /// Mods' loot kinds see `origin` and this level; no `loot_drops` event, since nothing
    /// drops. None for a table that isn't there, a stale or parked handle, a client, and a
    /// stale `entity`.
    #[access(WorldOnly)]
    fn level_roll_loot(
        &mut self,
        level: LevelRef,
        table: &str,
        origin: [f64; 3],
        tool: Option<&ItemStack>,
        entity: Option<EntityRef>,
    ) -> Result<Option<Vec<ItemStack>>, StackWriteError>;
    /// Side: server.
    /// Roll a named table with the supplied [`LootRoll`] parameters. As with `roll_loot`, the
    /// table's sequence or the level random advances and the split stacks are returned without
    /// spawning drops. An omitted block state or block entity stays absent even at a loaded origin.
    ///
    /// Start with `LootRoll::new(origin)` or `LootRoll::default()` for no origin. Set
    /// `roll.luck = Some(2.5)` for a reward with bonus rolls. For a virtual block, use
    /// `roll.block_state = host.block_state_id("minecraft:oak_log[axis=x]")`. A `match_block`
    /// condition reads that state and the supplied [`LootBlockEntity`] when needed, while
    /// `location_check` reads the level at the origin. Set `roll.explosion_radius` to apply
    /// explosion survival and decay.
    ///
    /// Returns `Ok(None)` before drawing for a missing table, an unavailable level, a stale handle,
    /// invalid state, excessive NBT depth, non-finite origin or radius, or luck outside vanilla's
    /// attribute range (-1024 through 1024). An invalid tool returns a stack error. An empty roll is
    /// `Ok(Some(Vec::new()))`.
    #[access(WorldOnly)]
    fn level_roll_loot_with(
        &mut self,
        level: LevelRef,
        table: &str,
        roll: &LootRoll,
    ) -> Result<Option<Vec<ItemStack>>, StackWriteError>;
    /// Side: server.
    /// Send `ServerLevel.destroyBlockProgress` in this level: stages 0..9 show a crack,
    /// any other stage removes it. A machine uses a stable negative breaker id.
    /// Inside a transaction, notices wait for the root commit in call order; abort publishes
    /// no notice. Outside a transaction this executes immediately. True means accepted or
    /// queued, not already delivered.
    #[access(WorldOnly)]
    fn level_set_break_progress(
        &mut self,
        level: LevelRef,
        breaker: i32,
        pos: [i32; 3],
        progress: i32,
    ) -> bool;
    /// Side: server.
    /// Tell the clients the block at `pos` changed (`Level.sendBlockUpdated`): its state and
    /// block entity data are sent again at the end of the tick, without writing anything, for
    /// a mod that changed what a block shows by other means than a block write. False, with
    /// nothing queued, for a stale or parked handle, a client, and an unloaded or out-of-height
    /// position. True with no player to notify (no one is in the level) when the position is
    /// valid: the chunk is marked changed and nothing is sent.
    /// Inside a transaction this waits for the root commit; abort publishes no notice.
    /// Outside a transaction this executes immediately. True means accepted or queued,
    /// not already delivered.
    #[access(WorldOnly)]
    fn level_send_block_updated(&mut self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Queues the loaded chunks `chunks` (chunk coordinates) of the level in place, and the loaded
    /// chunks around them, to be lit again whole from their blocks, for a mod that wrote blocks by
    /// other means (`edit_blocks` queues the same relight for its own chunks). Accepted at once and
    /// never lit during the call: the light jobs run at the level's next light update, as those of `edit_blocks` and
    /// `level_check_light` do, and a column whose eight
    /// neighbours are not all loaded waits until they are. The light that changed goes to the
    /// players who see that chunk's border, as any relight's does. There is no completion event
    /// and no per-call count of finished chunks: a mod that needs the new light reads it on a
    /// later tick (`level_brightness`), and `chunk_resend` sends the chunk with whatever light has
    /// landed by the end of that tick. Returns how many columns were queued, the ring included; a
    /// column not loaded, or already waiting in the queue, is not counted. The queue is bounded
    /// (4096 columns in all, and 256 chunks a call): a call that would pass either is refused
    /// whole with `TooManyChunks`, whose `max` is how many chunks a call may take now. Each
    /// refusal queues nothing and is named by `ChunkRefusal`: `Stale`, `Client`, `NotInPlace` (a
    /// level that is not the one being ticked) and `TooManyChunks`.
    #[access(WorldOnly)]
    fn level_relight_chunks(
        &mut self,
        level: LevelRef,
        chunks: &[[i32; 2]],
    ) -> Result<u32, ChunkRefusal>;
    /// Side: server.
    /// Sends the loaded chunk whole again, with its light, block entities and biomes as they are
    /// at the end of the tick, to every player watching it (`chunk_watchers`), as a chunk
    /// `edit_blocks` changed is sent: one packet instead of a block update per changed block.
    /// Ok with nothing sent when no player is in the level. Each refusal queues nothing and is
    /// named by `ChunkRefusal`: `Stale`, `Client`, `NotInPlace` and `NotLoaded`.
    #[access(WorldOnly)]
    fn chunk_resend(&mut self, chunk: ChunkRef) -> Result<(), ChunkRefusal>;
    /// Side: server.
    /// Generate the terrain of each loaded chunk of `chunks` again from the level's own generator
    /// and seed, as a fresh world would (noise, surface, carvers, structures, then the features,
    /// which may spill into the eight chunks around), and put it in place of what stands there:
    /// blocks, biomes and block entities are the new ones, light is queued to be worked out again,
    /// and the chunk goes whole to its watchers at the end of the tick. Entities and players stay.
    /// The ring around each chunk is generated for the features but not written. Returns how many
    /// chunks were replaced. Refusals are whole, checked before any chunk changes, and named by
    /// `RegenRefusal`: `Stale`, `Client`, `NotInPlace`, `NotLoaded` (a chunk is not loaded),
    /// `NoGenerator` (the level has no engine generator or it could not generate a requested
    /// chunk or a required neighbour) and `TooManyChunks` (over 64 distinct stored chunks per
    /// call, since generation runs on the server thread).
    #[access(WorldOnly)]
    fn level_regenerate_chunks(
        &mut self,
        level: LevelRef,
        chunks: &[[i32; 2]],
    ) -> Result<u32, RegenRefusal>;
    /// Side: server.
    /// Plays sound event `sound` at `at` for the players in this level
    /// within range (16 blocks, times the volume above 1), as
    /// `ServerLevel.playSound(null, ...)` does, under `source`'s volume
    /// slider. A `minecraft:` event must be registered; a mod's goes by name
    /// and is heard where its resources define it. True means queued, not
    /// heard.
    #[access(WorldOnly)]
    fn level_play_sound(
        &mut self,
        level: LevelRef,
        sound: &str,
        at: [f64; 3],
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool;
    /// Side: server.
    /// Draws the next seed from the server's sound-seed stream without playing
    /// a sound, as `Level.playSound` does (`soundSeedGenerator.nextLong()`)
    /// before forwarding to `playSeededSound`. Pair it with
    /// [`LevelRef::play_seeded_sound`] or
    /// [`EntityRef::play_seeded_bound_sound`] when a caller decides after the
    /// draw whether the sound is sent so the stream stays aligned. Note that
    /// Horizon currently shares one server-wide sound-seed stream across
    /// levels. Returns `None` on a client, for a stale level handle, or when no
    /// server host is active.
    #[access(WorldOnly)]
    fn level_next_sound_seed(&mut self, level: LevelRef) -> Option<i64>;
    /// Side: server.
    /// Plays sound event `sound` at `at` with an explicit `seed` for the
    /// players in this level within range (16 blocks, times the volume above
    /// 1), leaving out `except` if given, as
    /// `ServerLevel.playSeededSound(except, x, y, z, ...)` does. Unlike
    /// [`LevelRef::play_sound`], this sends `seed` directly and does not
    /// advance the sound-seed stream. True means queued, not heard; false on a
    /// client, for a stale level or `except` player handle, an unknown
    /// `minecraft:` event, or arguments the network cannot carry.
    #[access(WorldOnly)]
    fn level_play_seeded_sound(
        &mut self,
        level: LevelRef,
        sound: &str,
        at: [f64; 3],
        source: SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<PlayerRef>,
        seed: i64,
    ) -> bool;
    /// Side: server.
    /// `level_play_sound`, leaving `except`'s player's client out, as
    /// `ServerLevel.playSound(except, ...)` does: a fake player has no client
    /// and leaves no one out; a stale handle queues nothing and returns
    /// `false`.
    #[access(WorldOnly)]
    fn level_play_sound_except(
        &mut self,
        level: LevelRef,
        sound: &str,
        at: [f64; 3],
        source: SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<PlayerRef>,
    ) -> bool;
    /// Side: server.
    /// Sends `count` particles around `at` to the players in this level
    /// within 32 blocks, as `ServerLevel.sendParticles` does: each offset is
    /// a Gaussian times `spread`, and `speed` scales their motion (a zero
    /// count sends one particle moving along `spread`). Block particle types
    /// need `state`; item particles need `options.item_stack` (validated against
    /// the item registry and stack limits). Trail and vibration remain unsupported.
    /// True means queued, not drawn.
    #[access(WorldOnly)]
    fn level_send_particles(
        &mut self,
        level: LevelRef,
        options: &ParticleOptions,
        state: Option<BlockState>,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool;
    /// Side: server.
    /// `level_send_particles` with `ServerLevel.sendParticles`' `force` set: the same
    /// particle, validation and answer, sent to the players within 512 blocks instead of 32
    /// and drawn whatever their particle setting (vanilla's `overrideLimiter`). True means
    /// queued, not drawn.
    #[access(WorldOnly)]
    fn level_send_particles_forced(
        &mut self,
        level: LevelRef,
        options: &ParticleOptions,
        state: Option<BlockState>,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool;
    /// Side: server.
    /// `level_send_particles` around each of `positions`, in order, in one call:
    /// every position is checked as the single one is, and all of them are
    /// queued or none if any would be refused. It saves the mod's calls only:
    /// each position is still a request of its own. An empty list queues
    /// nothing and answers true; more than 4096 positions answer false.
    #[access(WorldOnly)]
    fn level_send_particles_at(
        &mut self,
        level: LevelRef,
        options: &ParticleOptions,
        state: Option<BlockState>,
        positions: &[[f64; 3]],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool;
    /// Side: server.
    /// `level_send_particles` for a mod's own particle type (`options` names it) with four
    /// numbers of its own: a provider reads them as `ModParticle::state` when the particle
    /// spawns, on this server's window and on each client that offers `horizon:mod_particle_data`
    /// (a Horizon build without it draws the particle with zero state). False for a type
    /// that is not a mod's, for a non-finite number, and for what `level_send_particles`
    /// refuses. Block state is not taken: a mod's type has none. True means queued, not drawn.
    #[access(WorldOnly)]
    fn level_send_particles_data(
        &mut self,
        level: LevelRef,
        options: &ParticleOptions,
        data: [f32; 4],
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool;
    /// Side: server.
    /// Plays level event `id` at `pos` with `data` for the players near it
    /// (`Level.levelEvent(null, id, pos, data)`): `1000`s are sounds, `2000`s
    /// particles, as vanilla's `LevelEvent` numbers them (`2001` breaks a
    /// block with state id `data`). No player is left out, the acting one
    /// included. False for an event that carries a block state (2001, 2014,
    /// 3008) when `data` isn't one.
    #[access(WorldOnly)]
    fn level_level_event(&mut self, level: LevelRef, id: i32, pos: [i32; 3], data: i32) -> bool;
    /// Side: server.
    /// Plays level event `id` at `pos` with `data` for every player on the
    /// server, in every level and at any distance (`ServerLevel.globalLevelEvent`).
    /// Vanilla's ids are the wither's spawn (`1023`), the dragon's death
    /// (`1028`) and an End portal opening (`1038`): the client has a sound for
    /// them only through this global form, played two blocks from the camera
    /// towards the position the player is sent. Each player gets a position
    /// of their own: `pos` in this level within 32 blocks of its centre, the
    /// block 32 blocks from them towards that centre further away, and the
    /// block they stand in for a player in another level.
    /// With the `global_sound_events` game rule off it is a plain
    /// [`level_event`](Self::level_level_event), as vanilla falls back: only
    /// the players of this level near `pos` get it. False for the same events
    /// and data `level_event` refuses, a parked level, a stale handle or a
    /// client.
    #[access(WorldOnly)]
    fn level_global_level_event(
        &mut self,
        level: LevelRef,
        id: i32,
        pos: [i32; 3],
        data: i32,
    ) -> bool;
    /// Side: server.
    /// Sends game event `event` (`minecraft:block_change`...) from `at`, as
    /// `Level.gameEvent(event, at, context)` does: sculk sensors, shriekers,
    /// wardens and allays receive the optional source and affected state.
    /// Returns false without emitting for an unknown event, invalid position,
    /// stale or foreign source, unregistered state, client or inactive level.
    #[access(WorldOnly)]
    fn level_game_event(
        &mut self,
        level: LevelRef,
        event: &str,
        at: [f64; 3],
        context: GameEventContext,
    ) -> bool;
    /// Side: server.
    /// Queues block event `a`, `b` for `block` at `pos`, as `ServerLevel.blockEvent(pos, block,
    /// a, b)` does: after this tick's scheduled ticks the level runs the block's
    /// `triggerEvent` with them (a powered piston's 0 extends it, a note block's plays its
    /// note, a bell's 1 rings it) if `pos` still holds `block`, and a handled event reaches the
    /// players' copy of the block. The same event queued twice runs once; one in a chunk
    /// that isn't ticking waits for it. True means queued, not handled. False for a block
    /// key no block has, a position outside the level's build height, a parked level, a stale
    /// handle or a client.
    ///
    /// Receive the event in `BlockPart::block_event` or, if the block passes
    /// it on, in `BlockEntityPart::block_entity_event`. The server receives
    /// both integers in full. Return `Some(true)` there to send the low byte of
    /// each to the same hooks on nearby clients.
    #[access(WorldOnly)]
    fn level_block_event(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        block: BlockKey,
        a: i32,
        b: i32,
    ) -> bool;
    /// Side: server.
    /// Explodes at `center` as vanilla's full `Level.explode(source,
    /// damageSource, calculator, x, y, z, radius, fire, interaction,
    /// smallParticles, largeParticles, blockParticles, sound)` does
    /// (`native_explode`), `source` being the exploding entity, or none. The
    /// causing entity comes from it, never from the caller: a primed TNT's
    /// owner, a living entity itself, a projectile's owner when that is
    /// living, else none. With both the damage is
    /// `minecraft:player_explosion`, else `minecraft:explosion`, unless
    /// `settings` names a damage type, and a kill credits the causing entity.
    /// `interaction` says what happens to blocks (`Mob` asks the source's
    /// `entity_mob_griefing`, `Trigger` only works buttons, levers, doors and
    /// the like); `fire` lights some of the air around whatever it is.
    /// `settings` holds the damage calculator, particles and sound, each
    /// vanilla's default when `None`. Vanilla has no radius limit,
    /// but a mod's blast takes at most 64 (vanilla's biggest are 6 and 7): a
    /// big blast costs the blocks its rays find, and one of 0 or below finds
    /// none. Refused, with nothing exploded and no hook told, as
    /// [`ExplodeError`] says.
    #[access(WorldOnly)]
    fn level_explode(
        &mut self,
        level: LevelRef,
        source: Option<EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: ExplosionInteraction,
        settings: ExplosionSettings,
    ) -> Result<(), ExplodeError>;
    /// Side: server.
    /// The resistance the blast `level.explode(host, source, center, radius, fire, interaction)`
    /// would set off would meet in the cell at `pos`, as its rays read it
    /// (`ExplosionDamageCalculator.getBlockExplosionResistance`), without exploding anything. The
    /// larger of the block's answer (its parts' `explosion_resistance` first, then its own value)
    /// and the fluid's (water and lava 100); `NoResistance` for air with no fluid. The blast's
    /// calculator is the one `explode` gives that source, read from the same selection: as
    /// vanilla's `EntityBasedExplosionDamageCalculator` asks the source, a primed TNT minecart's
    /// rails and the blocks under them resist 0 (and the blast spares them), and a dangerous
    /// wither skull caps a block it may destroy at 0.8; any other source has the default one.
    /// A respawn anchor's water cell
    /// belongs to the anchor's own sourceless blast, which no description names, so no read sees
    /// it. The causing entity and damage type come from `source` as for `explode`, and parts are
    /// asked with that `ExplosionStart`. `Unavailable` for a stale level or `source`, a chunk
    /// that isn't loaded (it is never loaded) or a state the game doesn't know; None only from a
    /// host without a game. The level does not change.
    #[access(WorldOnly)]
    fn level_explosion_resistance(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        source: Option<EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: ExplosionInteraction,
    ) -> Option<ExplosionResistance>;
    /// Side: server.
    /// `level_explosion_resistance` for every cell of `cells`, one answer a cell in the order
    /// `cells` gives them. A state is asked once per call only when every part on its block that
    /// answers `explosion_resistance` declares the answer pure
    /// (`BlockPart::explosion_resistance_is_pure`); otherwise its parts are asked once a cell.
    /// Refused, with nothing read, for an inverted area or more than
    /// `ResistanceCells::MAX` (262,144) cells: it runs on the server tick, so read big areas in
    /// pieces.
    #[access(WorldOnly)]
    fn level_explosion_resistances(
        &mut self,
        level: LevelRef,
        cells: &ResistanceCells,
        source: Option<EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: ExplosionInteraction,
    ) -> Result<Vec<ExplosionResistance>, ResistanceCellsError>;
    /// Side: server.
    /// Destroys the blocks at `positions` as the blast `level.explode(host, source, center,
    /// radius, fire, interaction)` would destroy them, without casting its rays, hurting or
    /// pushing entities, or any packet or sound: a mod that casts its own rays breaks what they
    /// found with it, spread over ticks if it likes. A Horizon addition. Each call is one
    /// explosion to the hooks: `explosion_start` first, which may cancel it (then nothing breaks
    /// and the answer is 0), then, for a radius of at least 0.00001, `explosion_detonate` with
    /// the positions as its block list, in the order given, a repeated one once; a listener may
    /// only take positions out (spare them), and one it adds is ignored. Then the block step in
    /// vanilla's order: the positions shuffled with the level's random, and each block hit as
    /// the blast hits one (air skipped; `can_drop_from_explosion`; loot with the radius under
    /// the decay interaction; experience when the causing entity is a player;
    /// `on_block_exploded`, whose default sets air and primes TNT owned by the causing entity),
    /// the drops of the whole call merged and popped after the last block; then, with `fire`, a
    /// third of the cells left air above a solid block catch fire, under `None` too. `None`
    /// breaks nothing else, and `Trigger` only works the blocks it may. Unlike vanilla's rays, a
    /// position in a chunk that isn't loaded is skipped, never loaded and not counted, and so is
    /// one outside the level's height. The number of blocks destroyed: those that were not air
    /// when their turn came. `Err`, with nothing changed, for more than 65,536 positions
    /// (`ExplosionDestroyError::MAX_POSITIONS`), a stale level or `source`, or a centre or
    /// radius that isn't finite or a negative radius.
    #[access(WorldOnly)]
    fn level_explosion_destroy_blocks(
        &mut self,
        level: LevelRef,
        positions: &[[i32; 3]],
        source: Option<EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: ExplosionInteraction,
    ) -> Result<u32, ExplosionDestroyError>;
    /// Side: server.
    /// Strikes lightning at `at`, as summoning a `minecraft:lightning_bolt`
    /// does: it sets fire, hurts and converts what it hits (a pig to a
    /// zombified piglin...) and every player hears the thunder. With
    /// `visual_only` it only flashes and sounds (`setVisualOnly`). The
    /// `lightning_strike` hook hears it first with the cause `mod` and may
    /// cancel it. False for a chunk that isn't loaded or a canceled strike.
    #[access(WorldOnly)]
    fn level_strike_lightning(&mut self, level: LevelRef, at: [f64; 3], visual_only: bool) -> bool;
    /// Side: server.
    /// Drops `stack` as a broken block drops it (`Block.popResource`): an
    /// item entity at a random point within a quarter block of the middle of
    /// `pos` (three draws from the level random, made for an empty stack and
    /// with `block_drops` off too), with its own random motion and the
    /// default pickup delay of 10 ticks. None, with nothing spawned, for an
    /// empty stack or an unknown item, with the `block_drops` rule off, on a
    /// client, for a stale handle, a level not in place, once the entity ids run out, or an
    /// item a mod kept out (`entity_join_level`).
    /// Inside a transaction its join waits for the root commit, so a mod keeping the item out is not
    /// known at the call: the handle is returned and reads stale from the commit on.
    #[access(WorldOnly)]
    fn level_pop_resource(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        stack: ItemStack,
    ) -> Result<Option<EntityRef>, StackWriteError>;
    /// Side: server.
    /// Spawns `stack` as an item entity at `x y z` (`new ItemEntity(level, x,
    /// y, z, stack)` and `addFreshEntity`): its own random motion (up 0.2, up
    /// to 0.1 either way across), with `pickup_delay` ticks before it can be
    /// picked up, as `ItemEntity.setPickupDelay` at construction (vanilla
    /// passes 10 for a block's drop, 40 for a player's throw and 32767 for
    /// never). None, with nothing
    /// spawned, for an empty stack or an unknown item, a value that isn't
    /// finite, on a client, for a stale handle, a level not in place, or an
    /// item a mod kept out (`entity_join_level`).
    /// Inside a transaction its join waits for the root commit, so a mod keeping the item out is not
    /// known at the call: the handle is returned and reads stale from the commit on.
    #[access(WorldOnly)]
    fn level_spawn_item(
        &mut self,
        level: LevelRef,
        x: f64,
        y: f64,
        z: f64,
        stack: ItemStack,
        pickup_delay: u32,
    ) -> Result<Option<EntityRef>, StackWriteError>;
    /// Side: server.
    /// `spawn_item` with the item entity's motion set to
    /// `motion` (blocks a tick), as `new ItemEntity(level, x, y, z, stack,
    /// deltaX, deltaY, deltaZ)`, and the same `pickup_delay` ticks before it
    /// can be picked up (`ItemEntity.setPickupDelay`). None in the same
    /// cases, and for a motion that isn't finite.
    #[access(WorldOnly)]
    fn level_spawn_item_with_motion(
        &mut self,
        level: LevelRef,
        x: f64,
        y: f64,
        z: f64,
        stack: ItemStack,
        motion: [f64; 3],
        pickup_delay: u32,
    ) -> Result<Option<EntityRef>, StackWriteError>;
    /// Side: server.
    /// Awards `amount` experience at `x y z` as vanilla's `ExperienceOrb.award`
    /// does: orbs of the largest sizes first (2477, 1237, ... 3, 1), each
    /// drawing the id `tryMergeToExisting` compares from the level random and
    /// merging into an orb of the same value whose box meets the 1 block box
    /// around `x y z`, or else a new orb with its own random motion. The
    /// `block_drops` rule doesn't apply (vanilla's blocks check it before
    /// they award). True once the orbs are awarded, even if a mod keeps a new
    /// one out (`entity_join_level`). False, with no orbs, for 0, a
    /// value that isn't finite, on a client, for a stale handle or a level
    /// not in place. One call awards at most 1,000,000 points (about 400
    /// orbs): a larger `amount` is cut to that, so award in several calls.
    #[access(WorldOnly)]
    fn level_award_experience(
        &mut self,
        level: LevelRef,
        x: f64,
        y: f64,
        z: f64,
        amount: u32,
    ) -> bool;
    /// Side: server.
    /// Tell the neighbours of `pos` that a block changed there, as vanilla's own writes do:
    /// `Neighbours` (`Level.updateNeighborsAt`: a lever's or a button's own block, and the one
    /// it is attached to, when the signal it gives changes), `NeighboursExcept(direction)`
    /// (`updateNeighborsAtExceptFromFacing`: a diode's front) or `OutputSignal`
    /// (`updateNeighbourForOutputSignal`: the comparators beside it, when its comparator output
    /// changes without its state changing). `source` is the state whose block vanilla passes as
    /// the one that changed. Typed errors refuse stale/unavailable levels or invalid states
    /// without mutation; Ok(false) means an unloaded or out-of-height position.
    #[access(WorldOnly)]
    fn level_update_neighbors(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        source: BlockState,
        update: NeighbourUpdate,
    ) -> Result<bool, LevelWriteError>;
    /// Side: server.
    /// Tell the block at `pos` that `source`'s block beside it changed (`Level.neighborChanged`),
    /// as a diode tells the block in front of it before updating that block's neighbours.
    /// Typed errors refuse stale/unavailable levels or invalid states; Ok(false) means an
    /// unloaded or out-of-height position. Errors never mutate the level.
    #[access(WorldOnly)]
    fn level_neighbor_changed(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        source: BlockState,
    ) -> Result<bool, LevelWriteError>;
    /// Side: server.
    /// Replace the random of the server level `level` names with `random`,
    /// a stream `native_level_random` gave and the mod drew from. False where
    /// that gives `None`.
    #[access(WorldOnly)]
    fn level_set_random(&mut self, level: LevelRef, random: LegacyRandom) -> bool;
    /// Side: server.
    /// Place the configured feature `feature` at `pos` with the level's random, as `/place feature`
    /// does: a vanilla tree or mushroom by its feature id (`minecraft:oak`, `minecraft:birch`,
    /// `minecraft:huge_red_mushroom`), which is Paper's `World#generateTree` for each `TreeType`.
    /// `Ok(true)` when it placed something, `Ok(false)` when it ran and placed nothing, or the
    /// position is not loaded, out of the world or locked by a carrier transfer. Each refusal
    /// queues nothing and is named by `FeatureRefusal`: `Stale`, `Client`, `NotInPlace` and
    /// `UnknownFeature`. The changed blocks go out as the level's own writes do.
    #[access(WorldOnly)]
    fn level_generate_tree(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        feature: &str,
    ) -> Result<bool, FeatureRefusal>;
    /// Side: server.
    /// Place the registry structure `structure` (`minecraft:village_plains`, `minecraft:shipwreck`)
    /// with its start in the chunk of `pos`, as `/place structure` does (`Structure.generate` for
    /// that chunk, then `StructureStart.placeInChunk` for every chunk of the start's box with the
    /// level's random): its pieces, their block entities and loot, and the entities they carry.
    /// `Ok(true)` when it placed, `Ok(false)` when the structure found no start there, a chunk of
    /// its box is not loaded, `pos` is locked by a carrier transfer, or a piece failed to place.
    /// Each refusal queues nothing and is named by `StructureRefusal`: `Stale`, `Client`,
    /// `NotInPlace` and `UnknownStructure`. The changed blocks go out as the level's own writes do.
    #[access(WorldOnly)]
    fn level_generate_structure(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        structure: &str,
    ) -> Result<bool, StructureRefusal>;
    /// Side: server.
    /// Use `item` on the block at `pos` from `face` as a survival player standing beside that
    /// face would, with no player of the caller's: the engine runs the path a player's right
    /// click takes (`ServerGamePacketListenerImpl.handleUseItemOn`: reach, protection and the
    /// border, the block's use, then the item's `useOn`, with the mods' hooks) for a
    /// connectionless actor that exists for this call only, so every item does what it does in
    /// a hand (bucket, flint and steel, hoe, shovel, axe, bone meal, spawn eggs, mod items).
    /// `item` is a value: nothing is taken from anywhere, and what the use costs is the mod's to
    /// decide. `Success` when the click was consumed, `Pass` when nothing took the item, `Fail`
    /// when the click was refused (an unloaded or locked position, out of reach, protected) or
    /// started an effect an actor cannot take part in (a menu, sleep, a ride). Each refusal acts
    /// on nothing and is named by `UseRefusal`: `Stale`, `Client`, `NotInPlace` and
    /// `UnknownItem`.
    #[access(WorldOnly)]
    fn level_use_item_on_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        item: ItemStack,
        face: Direction,
    ) -> Result<InteractionResult, UseRefusal>;
    /// Side: both.
    /// Apply bone meal to the block at `pos` as a dispenser does (`BoneMealItem.growCrop`, then
    /// `growWaterPlant`), with no player and no item: the mods' `bonemeal` hook first, level event
    /// 1505 when something grew. True when something grew; false for a refused write, a stale or
    /// parked handle, a client, and a block that did not grow.
    #[access(WorldOnly)]
    fn level_bone_meal(&mut self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: both.
    /// Set the biome of the 4x4x4 cell holding `pos` to `biome` (`minecraft:plains`), as
    /// `/fillbiome` does for one cell. False for a refused write, a stale or parked handle, a
    /// client, an unknown biome and an unchanged cell.
    /// Tentative reads see the new cells inside a transaction. Abort restores the cells
    /// without publishing. Saving, remeshing and resending wait for the outermost commit,
    /// once per column. Outside a transaction they run immediately.
    #[access(WorldOnly)]
    fn level_set_biome(&mut self, level: LevelRef, pos: [i32; 3], biome: &str) -> bool;
    /// Side: server.
    /// Set the biome of every 4x4x4 cell that holds a block of the half-open box `min <= pos < max`
    /// to `biome` (`minecraft:plains`), as `/fillbiome` does, and return how many cells changed.
    /// Each changed column is sent again (`chunk_resend`'s effect) as `level_set_biome` does, once
    /// per commit. Reading the biomes back is `level_biome_at`. An empty box (any minimum at or
    /// above its maximum) changes nothing. Refusals are whole and named by `BiomeFillRefusal`:
    /// `Stale`, `Client`, `NotInPlace`, `UnknownBiome`, `NotLoaded` (a column of the box is not
    /// loaded, or the box leaves the world's height) and `TooManyCells` (over 16,384 cells a call).
    #[access(WorldOnly)]
    fn level_fill_biome(
        &mut self,
        level: LevelRef,
        min: [i32; 3],
        max: [i32; 3],
        biome: &str,
    ) -> Result<u32, BiomeFillRefusal>;
    /// Side: server.
    /// Attempt to start the Ender Dragon respawn sequence (`EnderDragonFight.tryRespawn`),
    /// as placing an End crystal on the exit portal does. Loads the fight first if needed.
    /// Returns true if a new respawn started; false if the fight is not won, a respawn is
    /// already running, fewer than four crystals sit around the exit portal, or the handle
    /// is stale, on a client, not the End, or the End is not in place.
    #[access(WorldOnly)]
    fn level_dragon_fight_try_respawn(&mut self, level: LevelRef) -> bool;
    /// Side: server.
    /// Clear beams and invulnerability from crystals on the End's obsidian pillars
    /// (`EnderDragonFight.resetSpikeCrystals`). Loads the fight first if needed.
    /// Returns false for a stale handle, a client, a level other than the End, or when the
    /// End is not in place.
    #[access(WorldOnly)]
    fn level_dragon_fight_reset_spike_crystals(&mut self, level: LevelRef) -> bool;
    /// Side: server.
    /// Like [`LevelRef::portal_destination`], and when a nether portal has no existing exit
    /// within reach, builds one with vanilla's `PortalForcer.createPortal` and fires
    /// `portal_create` (which cannot veto). Refused with [`PortalError::InTransaction`]
    /// inside an open world transaction.
    #[access(WorldOnly)]
    fn level_find_or_create_portal_exit(
        &mut self,
        level: LevelRef,
        portal_pos: [i32; 3],
        size: [f64; 2],
    ) -> Result<PortalExit, PortalError>;
    /// Side: both.
    /// Place one of the biome's bone meal features (its flower patches, vanilla's
    /// `getBoneMealFeatures`) at the air block `pos`, as the 12.5 % branch of
    /// `GrassBlock.performBonemeal` does, for a block that runs the grass spread from its own
    /// position (a mod's grass slab, whose own bone meal cannot ask the biome). The feature
    /// is vanilla's, so a mod biome's flowers are included. False for a refused write, a block
    /// that is not air, a biome with no such feature, a feature that did not place, a stale or parked handle
    /// and a client.
    #[access(WorldOnly)]
    fn level_bone_meal_flower(&mut self, level: LevelRef, pos: [i32; 3]) -> bool;
}
/// The handles' client reads of the `levels` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait LevelsClientBackend {
    /// Side: client.
    /// The displayed client level's configured tick rate (`ClientLevel.tickRateManager().tickrate()`),
    /// including while frozen. Returns `Ok(None)` for stale handles, other/viewed levels, or a
    /// client without a level, and `Err(LevelReadError::Unavailable)` outside a readable phase.
    /// Callable from both `render_frame_pre` and `render_frame_post` as well as client ticks.
    #[access(WorldOnly)]
    fn level_tick_rate(&self, level: LevelRef) -> Result<Option<f32>, LevelReadError>;
}
/// The handles' client writes of the `levels` area, implemented by the game and reached through [`ClientBackendMut`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait LevelsClientBackendMut {
    /// Side: client.
    /// Show or clear the crack of `breaker` on the block at `pos` in this client's own view
    /// (`LevelRenderer.destroyBlockProgress`): stages 0..9 show a crack, any other stage removes
    /// it. Nothing is sent to the server or to other players, and a crack not updated for 400
    /// ticks goes away. False for a stale or foreign level or before login.
    ///
    /// ```compile_fail
    /// use mod_api::{LevelRef, ServerHost};
    /// fn wrong_side(level: LevelRef, host: &mut dyn ServerHost) {
    ///     level.set_client_break_progress(host, -1, [0, 64, 0], 3);
    /// }
    /// ```
    #[access(WorldOnly)]
    fn level_set_client_break_progress(
        &mut self,
        level: LevelRef,
        breaker: i32,
        pos: [i32; 3],
        progress: i32,
    ) -> bool;
}
