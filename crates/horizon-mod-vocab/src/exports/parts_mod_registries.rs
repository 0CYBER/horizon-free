//! Code registries declared at startup and read on the server.
pub use parts::{ModRegistry, ModRegistryEntry, ModRegistryReader, ModRegistrySink};
mod __private {
    pub use crate::parts::{mod_registry_contains, mod_registry_entries};
}
