use super::*;

impl Game<'_> {
    /// What a living entity's worn armour is drawn with this frame: once a frame for each mob,
    /// armour stand and player in view, with its render state and `appearance`, nothing
    /// replaced, in which mods set a slot's dye colour, trim or drawn item.
    pub(in crate::game) fn native_render_worn_appearance(
        &self,
        entity: &MobRender<'_>,
        appearance: &mut mod_api::WornAppearance,
    ) {
        self.fire_render_worn_appearance(entity, appearance);
    }
}
