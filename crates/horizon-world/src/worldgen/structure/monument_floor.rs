//! The ocean monument's floor hook, alone in its module: a `[[native.mixin]]` copy of a replaceable
//! function takes its module's imports with it, so this one imports nothing a mod's copy can't reach.

/// The bottom of an ocean monument's building (`OceanMonumentPieces.MonumentBuilding`'s bounding
/// box): y 39, in vanilla. Its rooms and the water it fills follow the building. Asked by every new
/// building and by every saved one rebuilt after load, which vanilla builds again from the same
/// constructor. A mod that deepens the oceans, such as a port of Tectonic (`monument_offset`),
/// replaces this with a `[[native.mixin]]` to lower monuments with the ocean floor.
#[horizon_mod_api_macros::replaceable]
pub fn monument_floor_y() -> i32 {
    39
}

/// The configured Tectonic monument offset is relative to vanilla's floor.
pub fn monument_floor_y_with_offset(offset: Option<i32>) -> i32 {
    monument_floor_y().wrapping_add(offset.unwrap_or(0))
}
