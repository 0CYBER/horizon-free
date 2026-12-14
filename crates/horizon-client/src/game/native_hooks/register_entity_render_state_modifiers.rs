use super::*;

impl Game<'_> {
    /// The per-entity render-state modifiers, registered once on the client before resources load.
    pub(in crate::game) fn native_register_entity_render_state_modifiers(
        context: &mod_api::RegistrationContext,
        modifiers: &mut dyn EntityRenderStateModifiers,
    ) {
        Self::fire_register_entity_render_state_modifiers(context, modifiers);
    }
}
