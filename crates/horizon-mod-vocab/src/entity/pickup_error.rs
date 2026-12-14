use crate::NoBackend;

/// Why a player could not touch an item entity or experience orb now
/// ([`PlayerRef::touch_item`](crate::PlayerRef::touch_item),
/// [`PlayerRef::touch_orb`](crate::PlayerRef::touch_orb)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PickupError {
    /// The player, item entity, or experience orb is stale, gone, dead,
    /// or in another level (or, for `touch_orb`, the entity is not an
    /// experience orb).
    Stale,
    /// Called on a client, or where the server world is unavailable.
    Unavailable,
    /// Called inside an open transaction: pickups mutate inventory,
    /// statistics, ground entities, experience, and send take packets
    /// outside the transaction journal.
    InTransaction,
}

impl NoBackend for PickupError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}
