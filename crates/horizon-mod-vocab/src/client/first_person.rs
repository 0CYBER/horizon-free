//! Moved here from the game so mods can name it.
#[allow(unused_imports)]
use crate::*;
/// `InteractionHand`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum Hand {
    Main,
    Off,
}
impl Hand {
    pub const BOTH: [Hand; 2] = [Hand::Main, Hand::Off];
}

/// The local player's attack/use input for one client tick
/// (`client_click_input`): what the engine is about to consume, replaceable
/// by a native mod.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods read it and may build a replacement
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClickInput {
    /// `Clicks::miss_time`: ticks the attack stays idle after a miss (`missTime`).
    pub miss_time: i32,
    /// `Clicks::right_click_delay`: ticks until a held use key acts again (`rightClickDelay`).
    /// Synchronized with `use_delay` when replaced by `client_click_input`.
    pub right_click_delay: i32,
    /// `Game::use_delay`: ticks until the held use button uses again.
    /// Synchronized with `right_click_delay` when replaced by `client_click_input`
    /// (takes precedence if both are changed).
    pub use_delay: u32,
    /// Attack clicks queued for this tick (`keyAttack` presses).
    pub attack_clicks: u32,
    /// Use clicks queued for this tick (`keyUse` presses).
    pub use_clicks: u32,
    /// The attack button is held (`keyAttack.isDown()`).
    pub attack_down: bool,
    /// The use button is held (`keyUse.isDown()`).
    pub use_down: bool,
}
