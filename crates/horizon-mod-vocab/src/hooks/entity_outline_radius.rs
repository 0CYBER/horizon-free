//! The `entity_outline_radius` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// How wide the glowing outline is: the `Radius` of vanilla's `entity_outline_box_blur`,
    /// which spreads each entity's edge. Asked once a frame in which outlines are drawn, not
    /// per entity: the one blur covers every glowing entity. `radius` comes in as vanilla's 2.
    /// Set it anywhere from 0 to 8: below 2 is thinner, above it wider, and at 0 the edge
    /// is not spread and is left so faint it can hardly be seen. Anything else, NaN
    /// included, keeps 2. Which entities glow and in which colour is `entity_outline`'s.
    /// It changes only what this client draws. With no listener nothing changes. Client-side.
    /// API @API:entity_outline_radius@.
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (NeoForge has no outline width hook)"
    )]
    fn entity_outline_radius();
}
