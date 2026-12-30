//! The `fishing_medium` hook's answer.
use crate::*;

/// Where a fishing bobber outside water floats and fishes, answered by
/// `Hooks::fishing_medium`: lava, the void under an island, a cloud. In the block of
/// `surface` or below, the bobber floats and fishes as in still water; above it, it
/// falls as anywhere else.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct FishingMedium {
    /// The height the bobber floats at (world Y), as water's surface is.
    pub surface: f64,
    /// The loot table a catch from here rolls (`mymod:gameplay/lava_fishing`); None, or a
    /// table that isn't loaded, rolls `minecraft:gameplay/fishing`.
    pub loot_table: Option<Identifier>,
    /// The fewest and most ticks a fish takes to come, drawn when the bobber starts
    /// waiting, less the rod's Lure as in water. None keeps vanilla's 100 to 600.
    pub lure_ticks: Option<(i32, i32)>,
}

impl FishingMedium {
    /// A medium with its surface at `surface`, with vanilla's loot table and wait.
    pub fn new(surface: f64) -> Self {
        Self {
            surface,
            loot_table: None,
            lure_ticks: None,
        }
    }
}
