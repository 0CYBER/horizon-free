use super::*;

impl Game<'_> {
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
    /// fog stay the fluid's own. With several models for one fluid the first wins.
    ///
    /// Asked at startup and on resource reload before baking, and only on the client.
    pub(in crate::game) fn native_register_fluid_models(
        context: &mod_api::RegistrationContext,
        models: &mut Vec<mod_api::FluidModel>,
    ) {
        Self::fire_register_fluid_models(context, models);
    }
}
