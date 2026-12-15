//! The four collision flags a player's last move (`Entity.move`) left behind.

/// The four collision flags Java Edition 26.3 `Entity.move` records on a player:
/// horizontal (`horizontalCollision`), minor horizontal (`minorHorizontalCollision`),
/// vertical (`verticalCollision`), and vertical below (`verticalCollisionBelow`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PlayerCollisionFlags {
    /// `Entity.horizontalCollision`: whether the last move was stopped on X or Z.
    pub horizontal: bool,
    /// `Entity.verticalCollision`: whether the last move was stopped on Y (floor or ceiling).
    pub vertical: bool,
    /// `Entity.verticalCollisionBelow`: whether the last move was stopped moving downward.
    pub below: bool,
    /// `Entity.minorHorizontalCollision`: whether a horizontal collision was a minor glancing hit.
    pub minor: bool,
}

impl PlayerCollisionFlags {
    /// All four flags from a move.
    pub const fn new(horizontal: bool, vertical: bool, below: bool, minor: bool) -> Self {
        Self {
            horizontal,
            vertical,
            below,
            minor,
        }
    }
}
