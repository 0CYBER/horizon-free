//! The snow line hook, alone in its module: a `[[native.mixin]]` copy of a replaceable function
//! takes its module's imports with it, so this one imports nothing a mod's copy can't reach.

/// The highest y at which a biome keeps its own temperature (`Biome.getHeightAdjustedTemperature`):
/// `sea_level + 17`, in vanilla. Above it a biome cools with height, so that is where rain turns to
/// snow, water freezes and snow settles. Every reader of a biome's temperature at a height goes
/// through it: generation (freezing, snow layers, surface rules), the level's precipitation ticks
/// and the client's rain and snow. A mod that raises its mountains, such as a port of Tectonic
/// (`snow_start_offset`), replaces this with a `[[native.mixin]]` to move the snow line with them.
#[horizon_mod_api_macros::replaceable]
pub fn height_cooling_start(sea_level: i32) -> i32 {
    sea_level.wrapping_add(17)
}
