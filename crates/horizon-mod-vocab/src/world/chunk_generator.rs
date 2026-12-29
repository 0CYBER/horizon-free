//! Chunk generators a native mod registers: vanilla's `ChunkGenerator` with
//! its own terrain, as
//! [`register_chunk_generator`](crate::Registrar::register_chunk_generator)
//! hands it over once at startup. A level whose stem names `modid:void`, one
//! [`register_dimension`](crate::Registrar::register_dimension) made or a data
//! pack's, then generates by the mod's code.
//!
//! There is no `Host` here: chunks fill on the worldgen worker threads, so the
//! mod sees only the [`ChunkAccess`] of the chunk it fills, and a generator
//! keeps no mutable state because two workers can fill neighbouring chunks at
//! once. The level gets the generator's terrain, then the
//! [`VanillaStages`] it asks for.
use crate::{BlockKey, BlockMetadata, BlockState, ChunkPos, Compound};
use std::{borrow::Cow, sync::Arc};

/// The chunk a generator fills: vanilla's `ChunkAccess`, as far as terrain needs it. Positions
/// are world blocks.
pub trait ChunkAccess {
    /// Immutable block metadata from this worker's resource snapshot.
    fn metadata(&self) -> &dyn BlockMetadata;
    /// `ChunkAccess.getPos`.
    fn pos(&self) -> ChunkPos;
    /// The id of the level this chunk belongs to (`mymod:pocket`), so one stateless generator
    /// can tell the levels it serves apart.
    fn level(&self) -> &str;
    /// The level's seed: the world's seed.
    fn seed(&self) -> i64;
    /// The lowest block Y the terrain fills: the level's (`getMinY`), or with
    /// [`VanillaStages`] its noise settings', as vanilla's noise fill reads them.
    fn min_y(&self) -> i32;
    /// How many blocks up from [`min_y`](Self::min_y) the terrain fills: the
    /// level's build height (`getHeight`), or with [`VanillaStages`] its noise
    /// settings' height inside it.
    fn height(&self) -> i32;
    /// The block's default state. Resolve before the terrain-writing loop.
    fn state(&self, block: BlockKey) -> BlockState;
    /// A block state with partial properties; missing properties keep defaults.
    /// Resolve before the terrain-writing loop, never once per placed block.
    fn state_with(&self, block: BlockKey, properties: &[(&str, &str)]) -> BlockState;
    /// `setBlockState`: write `state` at `pos`, answering whether it was written. A position
    /// outside the chunk or the range [`min_y`](Self::min_y) and [`height`](Self::height) give is
    /// skipped.
    fn set_block(&mut self, pos: [i32; 3], state: BlockState) -> bool;
    /// `ChunkAccess.setBlockEntityNbt`: attach pending block-entity NBT to this chunk, promoted
    /// when the chunk becomes full (`LevelChunk.promotePendingBlockEntity`). The block position
    /// comes from the tag's `x`, `y` and `z` fields (`BlockEntity.getPosFromTag`, defaulting
    /// missing coordinates to 0; a position in another chunk is moved into this chunk at the same
    /// local section offset with a warning). Replaces any pending data already stored at that
    /// position. Data without a valid `id` identifier or outside the chunk's vertical range is
    /// skipped.
    fn set_block_entity_nbt(&mut self, nbt: Compound);
    /// The name of the biome at block `pos` (`minecraft:plains`), as the chunk's biome cells hold
    /// it: they are filled before `build_terrain` runs, so a generator can pick a surface by
    /// biome. Biomes are stored per 4x4x4 cell. None for a position outside the chunk or the
    /// range [`min_y`](Self::min_y) and [`height`](Self::height) give, and for a level whose
    /// biomes the engine does not name (one with no vanilla stage and a fixed biome source).
    fn biome_at(&self, pos: [i32; 3]) -> Option<String> {
        let _ = pos;
        None
    }
}

/// The chunk's biome cells at the biome step (`ChunkGenerator.createBiomes` /
/// `ChunkAccess.fillBiomesFromNoise`).
pub trait ChunkBiomes {
    /// `ChunkAccess.getPos`.
    fn pos(&self) -> ChunkPos;
    /// The id of the level this chunk belongs to (`mymod:pocket`), so one stateless generator
    /// can tell the levels it serves apart.
    fn level(&self) -> &str;
    /// The level's seed: the world's seed.
    fn seed(&self) -> i64;
    /// The lowest block Y the chunk stores (`getMinY`).
    fn min_y(&self) -> i32;
    /// How many blocks up from [`min_y`](Self::min_y) the chunk stores (`getHeight`).
    fn height(&self) -> i32;
    /// `ChunkAccess.fillBiomesFromNoise`: fill every 4×4×4 biome cell of the chunk, calling
    /// `resolver` once per cell with its quart coordinates `[qx, qy, qz]` (world block
    /// coordinates `>> 2`), in vanilla's `LevelChunkSection.fillBiomesFromNoise` order: sections
    /// bottom to top, and within each section `x`, then `y`, then `z`.
    ///
    /// Each returned string names a biome in the world (`minecraft:desert`, `mymod:crystal`); a
    /// biome the world does not have fails the chunk's biome step, naming it.
    fn fill_biomes_from_noise(&mut self, resolver: &mut dyn FnMut([i32; 3]) -> Cow<'static, str>);
}

/// The vanilla stages a level runs around a mod's terrain, in vanilla's chunk
/// status order: the structure starts and references before the terrain;
/// `surface` and then `carvers` after it, as `NoiseBasedChunkGenerator.buildTerrain`
/// runs them after its noise fill; then the FEATURES status, where
/// `ChunkGenerator.applyBiomeDecoration` places the structure pieces and the
/// biomes' placed features. The default is none of them: the level is the
/// generator's terrain alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// exhaustive: a generator builds it with a literal as its vanilla_stages answer
#[derive(horizon_mod_api_macros::Wire)]
pub struct VanillaStages {
    /// The level's material rule over the terrain: grass, sand, deepslate,
    /// bedrock and ore veins, from its `noise_settings`.
    pub surface: bool,
    /// The carvers of the level's biomes: caves and canyons, with the aquifer
    /// of its `noise_settings`.
    pub carvers: bool,
    /// The structures of the world's structure sets that may start in the
    /// level's biomes (`ChunkGenerator.createStructures`) and their pieces. A
    /// start is placed at the height of the level's `noise_settings` terrain
    /// (`getBaseHeight`), not of the generator's. None while the world's
    /// structures are turned off.
    pub structures: bool,
    /// The placed features of the level's biomes.
    pub features: bool,
}

/// A mod's chunk generator: vanilla's `ChunkGenerator`, whose code answers for
/// a level stem with `"generator": {"type": "modid:void"}`. Registered once,
/// deterministic for the same settings, seed, level and chunk.
pub trait ChunkGenerator: Send + Sync + 'static {
    /// Configure this level's terrain once when the level opens. `settings` is the stem's
    /// entire `generator` object as JSON text, including `type`, `biome_source` if present,
    /// and any fields your mod reads. A replacement sees its own id as `type`.
    ///
    /// `None` (the default) keeps the registered generator. `Some(Ok(generator))` uses that
    /// instance for this level alone, without calling `for_settings` on it. Keep the settings
    /// on the new instance so other levels can use different ones. `Some(Err(message))`
    /// refuses the level with its id, the generator's id and the message.
    fn for_settings(&self, _settings: &str) -> Option<Result<Arc<dyn ChunkGenerator>, String>> {
        None
    }
    /// `ChunkGenerator.buildTerrain`: write the terrain of `chunk`, which
    /// starts as air. The same level id, seed and chunk give the same blocks.
    fn build_terrain(&self, chunk: &mut dyn ChunkAccess);
    /// `ChunkGenerator.createBiomes`: fill the chunk's 4×4×4 biome cells at the biome step,
    /// before [`build_terrain`](Self::build_terrain) runs. The level's biome source has already
    /// filled the cells; the default does nothing, keeping the source's biomes.
    fn create_biomes(&self, chunk: &mut dyn ChunkBiomes) {
        let _ = chunk;
    }
    /// The vanilla stages the level runs after [`build_terrain`](Self::build_terrain),
    /// read at registration and once for each generator returned by
    /// [`for_settings`](Self::for_settings). None by default.
    fn vanilla_stages(&self) -> VanillaStages {
        VanillaStages::default()
    }
    /// Whether this generator leaves some chunks to vanilla, read at registration and once for
    /// each generator returned by [`for_settings`](Self::for_settings). True
    /// makes the level run vanilla's whole pipeline (noise terrain, surface, carvers, structures
    /// and features) over every chunk [`owns_chunk`](Self::owns_chunk) declines, while the chunks
    /// it owns get [`build_terrain`](Self::build_terrain) and the
    /// [`vanilla_stages`](Self::vanilla_stages) it asked for. False by default: the generator owns
    /// every chunk of its level.
    fn declines_chunks(&self) -> bool {
        false
    }
    /// The vanilla stages of the chunk it owns at `pos`, so a zone can keep vanilla caves,
    /// structures or decoration under its own terrain; defaults to
    /// [`vanilla_stages`](Self::vanilla_stages). Only asked when
    /// [`declines_chunks`](Self::declines_chunks) is true, with the same purity rules as
    /// [`owns_chunk`](Self::owns_chunk).
    fn stages_at(&self, level: &str, seed: i64, pos: ChunkPos) -> VanillaStages {
        let _ = (level, seed, pos);
        self.vanilla_stages()
    }
    /// Whether the generator builds the chunk at `pos` of the level `level` itself. Only asked
    /// when [`declines_chunks`](Self::declines_chunks) is true. It runs on the worldgen workers,
    /// more than once per chunk: keep it pure, cheap and deterministic for the same level, seed
    /// and chunk. Chunks already generated keep what they were built with.
    fn owns_chunk(&self, level: &str, seed: i64, pos: ChunkPos) -> bool {
        let _ = (level, seed, pos);
        true
    }
    /// Whether the chunk this generator builds at `pos` gets vanilla's creature packs for a new
    /// chunk (`NoiseBasedChunkGenerator.spawnOriginalMobs`), as the level's noise settings allow
    /// them. False by default: a mod's terrain has none. A chunk it declines under
    /// [`declines_chunks`](Self::declines_chunks) gets them as vanilla's own does. Same purity rules
    /// as [`owns_chunk`](Self::owns_chunk); asked on the game thread when a chunk is first built.
    /// A separate method, not a [`VanillaStages`] field: that type is published and exhaustive.
    fn vanilla_mobs_at(&self, level: &str, seed: i64, pos: ChunkPos) -> bool {
        let _ = (level, seed, pos);
        false
    }
}

/// The vanilla levels whose generator a mod replaced (`replace_level_generator`), `(level,
/// generator id)`, for the executable to hand to the engine before any world opens.
// hidden: the game's startup adapter reads them; mods declare them through the registrar.
#[doc(hidden)]
pub fn level_generator_replacements() -> Vec<(String, String)> {
    crate::parts::installed_level_generator_list()
        .iter()
        .map(|(level, generator)| (level.to_string(), generator.to_string()))
        .collect()
}

/// A registered API generator, before the game builds its worker adapter.
pub(crate) struct ChunkGeneratorInfo {
    pub(crate) id: Box<str>,
    /// Its [`ChunkGenerator::vanilla_stages`], asked once at registration.
    pub(crate) stages: VanillaStages,
    pub(crate) generator: Arc<dyn ChunkGenerator>,
}

/// Registered generators for the hidden game integration boundary: each id, its
/// vanilla stages and the generator.
// hidden: the game's startup adapter reads the registered generators; mods declare them through the registrar.
#[doc(hidden)]
pub fn chunk_generator_declarations() -> Vec<(String, VanillaStages, Arc<dyn ChunkGenerator>)> {
    crate::parts::installed_chunk_generator_list()
        .iter()
        .map(|info| (info.id.to_string(), info.stages, info.generator.clone()))
        .collect()
}
