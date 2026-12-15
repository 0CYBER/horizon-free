//! Refusals when a mod shows every client an entity as another type.

/// Why `entity.set_disguise` changed nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum EntityDisguiseRefusal {
    /// The call was made on a client; this is the server's.
    Client,
    /// The entity handle no longer names an entity in the world.
    StaleEntity,
    /// A type the clients cannot be shown as an entity: `minecraft:player`, which needs a Tab
    /// list entry of its own, and a type of a mod, which the clients do not have.
    Unsupported,
}

impl crate::NoBackend for EntityDisguiseRefusal {
    fn no_backend() -> Self {
        Self::StaleEntity
    }
}
