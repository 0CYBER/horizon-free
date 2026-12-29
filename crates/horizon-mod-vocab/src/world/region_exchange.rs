//! Refusals for the server's loaded-region operations.

/// Why [`crate::LevelRef::region_occupied`] could not answer or
/// [`crate::LevelRef::exchange_region`] left both levels unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum RegionExchangeError {
    /// No server backend, or a call outside a server tick or global scheduled task.
    Unavailable,
    /// A handle is from another world, or its level has closed or reopened.
    Stale,
    /// The two handles name the same level.
    SameLevel,
    /// A size is not positive, or a box leaves the world or build height.
    InvalidBounds,
    /// The operation exceeds a work limit.
    BudgetExceeded,
    /// A required column, its entities or one of its tick queues is unavailable.
    NotLoaded,
    /// A transaction, outstanding pass, pending save or other operation owns state.
    Busy,
    /// An occupant cannot travel, or a passenger group would be split.
    Occupied,
    /// A block, inventory or entity has state that cannot safely change levels.
    Unsupported,
    /// A moved entity would have an ambiguous identity.
    IdentityConflict,
}

impl crate::NoBackend for RegionExchangeError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl crate::AccessRefusal for RegionExchangeError {
    fn access_refused() -> Self {
        Self::Unavailable
    }
}
