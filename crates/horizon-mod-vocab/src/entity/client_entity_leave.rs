//! Why an entity leaves the client's level, for `client_entity_leave`.

/// Why an entity leaves a client's level, as far as the client knows. A server says only that an
/// entity is gone; read its health in the hook to guess whether it died.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ClientEntityLeaveReason {
    /// The server removed it from this client's view: it died, was picked up or despawned, went
    /// to another level or got too far away. Also an item the client saw taken whole.
    Removed,
    /// The server gave its id to another entity without removing it first.
    Replaced,
    /// The client's level closed with it still there: another dimension, a reconfiguration or
    /// a disconnect.
    LevelClosed,
}
