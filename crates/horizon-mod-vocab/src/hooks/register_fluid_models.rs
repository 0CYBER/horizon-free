//! The `register_fluid_models` hook: a declaration the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The models of your world fluids (NeoForge's `RegisterFluidModelsEvent`): push a
    /// `mod_api::FluidModel` per fluid whose look doesn't say all of it. Its
    /// sprites are block atlas textures, baked at every resource load from that pack's files, and
    /// its `tint` replaces the look's. A fluid without one draws its look's sprite on every surface,
    /// or water's textures when it has none.
    ///
    /// A model may also name `minecraft:water` or `minecraft:lava`, to change how vanilla's fluid
    /// looks: its still, flowing and overlay sprites and its tint, each absent one staying
    /// vanilla's. Replaced lava is drawn see-through when a sprite it uses has translucent pixels,
    /// so water's sprites let you see into it. Only the look changes: flow, damage, fire, light and
    /// fog stay the fluid's own. With several models for one id the first wins, and one naming the
    /// still fluid wins over one naming its flowing form.
    ///
    /// Asked at startup and on resource reload before baking, and only on the client.
    #[hook(
        side = "client",
        contract = "collect",
        out = "models",
        context = "registration",
        neoforge = "RegisterFluidModelsEvent"
    )]
    fn register_fluid_models();
}
