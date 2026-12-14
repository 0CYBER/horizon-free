//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;
/// The handles' server mutations of the `level_features` area, implemented by the game and reached through [`BackendMut`].
// hidden: a handle's backend, reached through `BackendMut`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait LevelFeaturesBackendMut {
    /// Side: server.
    /// Place a `worldgen/configured_feature` by its namespaced id (`minecraft:oak`) at `pos`
    /// with the level's random, as `/place feature` does (`PlaceCommand.placeFeature`): checks
    /// that the 3x3 chunk ring around `pos` is loaded, then runs `ConfiguredFeature.place` and
    /// processes the level events and entities it produced.
    /// `Ok(true)` when it placed, `Ok(false)` when it ran and found no room (leaving the ground
    /// untouched). Refusals change nothing and are named by [`PlaceFeatureRefusal`]: `Stale`,
    /// `Client`, `NotInPlace`, `NotLoaded` (a ring chunk not loaded, `pos` out of build height,
    /// or a carrier fence on `pos`), and `UnknownFeature` (no namespace, or not installed).
    #[access(WorldOnly)]
    fn level_place_feature(
        &mut self,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
    ) -> Result<bool, PlaceFeatureRefusal>;
    /// Side: server.
    /// Place a `worldgen/placed_feature` by its namespaced id at `pos` using direct placement
    /// (`PlacedFeature.place` with the level's random and no top feature), running its placement
    /// modifiers depth first.
    /// `Ok(true)` when any placement succeeded; `Ok(false)` when it ran and placed nothing
    /// (including when an earlier modifier yields no positions, retaining its random draws).
    /// Refusals are named by [`PlaceFeatureRefusal`]: `Stale`, `Client`, `NotInPlace`,
    /// `NotLoaded` (3x3 chunk ring not loaded, `pos` out of build height, or carrier fence),
    /// `UnknownFeature` (no namespace, or not installed in `worldgen/placed_feature`), and
    /// `BiomeFilter` (evaluation reached a `minecraft:biome` modifier without a top feature; a
    /// call reaching its own biome filter has placed nothing, while a nested placement may have
    /// written before an inner refusal with no rollback).
    #[access(WorldOnly)]
    fn level_place_placed_feature(
        &mut self,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
    ) -> Result<bool, PlaceFeatureRefusal>;
}
