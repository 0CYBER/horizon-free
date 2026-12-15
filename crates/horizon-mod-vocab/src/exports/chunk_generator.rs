pub use world::chunk_generator::{ChunkAccess, ChunkBiomes, ChunkGenerator, VanillaStages};
mod __private {
    /// The chunk generators the mods registered, for the executable to hand to
    /// the engine before any world opens.
    pub use crate::world::chunk_generator::chunk_generator_declarations;
    /// The vanilla levels a mod's generator owns, `(level, generator id)`.
    pub use crate::world::chunk_generator::level_generator_replacements;
}
