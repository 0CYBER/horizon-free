//! The `register_client_item_extensions` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Register this resource load's worn equipment item extensions: models,
    /// textures, and item providers together, before any client reload
    /// listener applies. Runs on every resource load so registrations repeat
    /// with the candidate assets.
    #[hook(
        side = "client",
        contract = "listen",
        context = "registration",
        neoforge = "RegisterClientExtensionsEvent"
    )]
    fn register_client_item_extensions();
}
