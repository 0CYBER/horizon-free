use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// Register this resource load's worn equipment item extensions
    /// (NeoForge's `RegisterClientExtensionsEvent`): models, textures and
    /// item providers together, on every resource load.
    #[allow(dead_code)] // Armour draw consumption and reload wiring land in a follow-up.
    pub(in crate::game) fn native_register_client_item_extensions(
        context: &mod_api::RegistrationContext,
        registrar: &mut dyn ClientItemExtensionsRegistrar,
    ) {
        Self::fire_register_client_item_extensions(context, registrar);
    }
}
