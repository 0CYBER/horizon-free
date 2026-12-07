//! Refusals when a mod places a registry structure (a village, a shipwreck) in a server level.

/// Why `level.generate_structure` was not tried: the call was refused before the structure ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum StructureRefusal {
    /// The level handle belongs to an earlier open of the world, or the level is gone.
    Stale,
    /// The call was made on a client; structures are placed by the server.
    Client,
    /// The level is not the one in place, the one being ticked; only that one is written.
    NotInPlace,
    /// No structure of that id is in the level's structure registry.
    UnknownStructure,
}

impl crate::NoBackend for StructureRefusal {
    fn no_backend() -> Self {
        Self::Stale
    }
}
