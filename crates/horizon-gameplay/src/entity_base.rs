//! Shared vanilla `Entity` base-state values (`Entity.saveWithoutId`):
//! `remainingFireTicks`, `isSilent`, `hasGlowingTag`, `isNoGravity`, and
//! `permanentlyInvulnerable`.

/// The five vanilla `Entity` base-state values kept per entity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityBaseState {
    pub fire_ticks: i32,
    pub silent: bool,
    pub glowing: bool,
    pub no_gravity: bool,
    pub invulnerable: bool,
}
