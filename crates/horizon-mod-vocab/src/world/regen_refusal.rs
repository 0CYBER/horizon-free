//! Refusals when a mod regenerates chunks of a server level.

/// Why `level.regenerate_chunks` changed nothing: the whole call was refused before any chunk changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum RegenRefusal {
    /// The level handle belongs to an earlier open of the world, or the level is gone.
    Stale,
    /// The call was made on a client; chunks are the server's.
    Client,
    /// The level is not the one in place, the one being ticked; only that one is written.
    NotInPlace,
    /// A chunk to regenerate is not loaded.
    NotLoaded,
    /// The level has no generator of the engine's own to regenerate from (a mod's terrain
    /// generator, a void or flat level), or it could not generate a requested chunk or a
    /// neighbour needed for decoration.
    NoGenerator,
    /// More chunks were given than one call may regenerate.
    TooManyChunks {
        /// The chunks given.
        asked: u32,
        /// The most chunks one call takes.
        max: u32,
    },
}

impl crate::NoBackend for RegenRefusal {
    fn no_backend() -> Self {
        Self::Stale
    }
}
