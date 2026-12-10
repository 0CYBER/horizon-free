//! `level.generate_chunk`: the generated chunk and why it was refused.
use crate::BlockState;

/// One 16-high section of a chunk generated on the side by `level.generate_chunk`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct GeneratedSection {
    /// The section's index: block y `section_y * 16` to `section_y * 16 + 15`. Sections come
    /// bottom to top, covering the level's build height.
    pub section_y: i32,
    /// The 4096 block states in vanilla's `LevelChunkSection.states` order: index
    /// `(y << 8) | (z << 4) | x`, each 0 to 15 inside the section.
    pub blocks: Vec<BlockState>,
    /// The 64 biome cells of 4x4x4 blocks, as ids (`minecraft:plains`), index
    /// `(y << 4) | (z << 2) | x` with each 0 to 3 inside the section.
    pub biomes: Vec<String>,
}

impl GeneratedSection {
    /// A section of the engine's making.
    pub fn new(section_y: i32, blocks: Vec<BlockState>, biomes: Vec<String>) -> Self {
        Self {
            section_y,
            blocks,
            biomes,
        }
    }
}

/// Why `level.generate_chunk` returned nothing. It never changes the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GenerateRefusal {
    /// The level handle belongs to an earlier open of the world, or the level is gone.
    Stale,
    /// The call was made on a client; generation is the server's.
    Client,
    /// The level is not the one in place, the one being ticked; only its generator is at hand.
    NotInPlace,
    /// The level has no generator of the engine's own (a level with no generator at all).
    NoGenerator,
    /// A seed other than the level's was given and the level's generator cannot be built again
    /// under one: a superflat world, or a mod's chunk generator. `None` always works.
    SeedUnsupported,
    /// The generator failed on the chunk or the ring around it.
    Failed,
}

impl crate::NoBackend for GenerateRefusal {
    fn no_backend() -> Self {
        Self::Stale
    }
}
