//! Moved here from the game so mods can name it.
#[allow(unused_imports)]
use crate::*;
/// When an F3 debug screen entry shows (`DebugScreenEntryStatus`). API @API:debug_entry_status@.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum DebugEntryStatus {
    /// Drawn whether F3 is open or not.
    AlwaysOn,
    /// Drawn while F3 is open.
    InOverlay,
    /// Not drawn.
    Never,
}

/// One of F3's charts. API @API:debug_entry_status@.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum DebugChart {
    /// The profiler's pie chart (F3+1).
    Profiler,
    /// The frame time and tick time charts (F3+2).
    Fps,
    /// The ping and bandwidth charts (F3+3).
    Network,
}

/// A screen corner for an overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}
impl Corner {
    pub const ALL: [Corner; 4] = [
        Corner::TopLeft,
        Corner::TopRight,
        Corner::BottomLeft,
        Corner::BottomRight,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Corner::TopLeft => "top_left",
            Corner::TopRight => "top_right",
            Corner::BottomLeft => "bottom_left",
            Corner::BottomRight => "bottom_right",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Corner::TopLeft => "Top left",
            Corner::TopRight => "Top right",
            Corner::BottomLeft => "Bottom left",
            Corner::BottomRight => "Bottom right",
        }
    }
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn parse(s: &str, default: Corner) -> Corner {
        Self::ALL
            .into_iter()
            .find(|c| c.name() == s)
            .unwrap_or(default)
    }
    pub fn top(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::TopRight)
    }
    pub fn left(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::BottomLeft)
    }
}
