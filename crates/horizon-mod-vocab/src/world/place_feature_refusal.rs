//! Refusals when a mod places a configured or placed feature in a server level.

/// Why `level.place_feature` or `level.place_placed_feature` was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PlaceFeatureRefusal {
    /// The level handle belongs to an earlier open of the world, or the level is gone.
    Stale,
    /// The call was made on a client; features are placed by the server.
    Client,
    /// The level is not the one in place, the one being ticked; only that one is written.
    NotInPlace,
    /// A chunk in the 3x3 ring around `pos` is not loaded, `pos` is outside build height,
    /// or a carrier transfer fence locks `pos`.
    NotLoaded,
    /// No feature of that namespaced id is installed in the level's live feature registry
    /// (`worldgen/configured_feature` for `place_feature`, `worldgen/placed_feature` for
    /// `place_placed_feature`).
    UnknownFeature,
    /// Direct placement of a placed feature reached a `minecraft:biome` placement modifier,
    /// which requires chunk decoration's top-feature context.
    BiomeFilter,
}

impl crate::NoBackend for PlaceFeatureRefusal {
    fn no_backend() -> Self {
        Self::Client
    }
}
