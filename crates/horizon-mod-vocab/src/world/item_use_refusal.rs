//! Refusals when a mod uses an item on a block with no player.

/// Why `level.use_item_on_block` did not try the item: the call was refused before the item ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum UseRefusal {
    /// The level handle belongs to an earlier open of the world, or the level is gone.
    Stale,
    /// The call was made on a client; items are used by the server.
    Client,
    /// The level is not the one in place, the one being ticked; only that one is written.
    NotInPlace,
    /// The stack is empty or its item is not in the item registry.
    UnknownItem,
}

impl crate::NoBackend for UseRefusal {
    fn no_backend() -> Self {
        Self::Stale
    }
}

impl From<crate::StackWriteError> for UseRefusal {
    /// A stack the game cannot take as an item (unknown, too large, bad text) is `UnknownItem`.
    fn from(_: crate::StackWriteError) -> Self {
        Self::UnknownItem
    }
}
