//! The `world_clouds` hook: declaration the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A native mod's clouds, drawn in the open world pass where the vanilla clouds would
    /// (after translucent terrain, before weather), replacing them (see [`WorldClouds`]).
    /// While a mixin replaces it, the vanilla cloud mesh is neither built nor drawn. Not
    /// called on the title screen, when a shader pack draws the clouds, under the OIT
    /// composite (the vanilla clouds draw there), or when the dimension or the Clouds
    /// option has no clouds. Native only: the pass is lent, not the GPU scheduler.
    #[hook(
        side = "client",
        contract = "listen",
        target = "mod_render::render::world_clouds",
        neoforge = "none (Horizon-only; NeoForge has no counterpart)"
    )]
    fn world_clouds();
}
