use super::*;

impl Game<'_> {
    /// `IItemExtension.canElytraFly`: may `stack`, worn by `entity`, glide?
    /// `can_glide` is vanilla's answer (`LivingEntity.canGlideUsing`); set
    /// `glide` either way. Server-side.
    pub(in crate::game) fn native_item_can_glide(
        &mut self,
        stack: &ItemStack,
        entity: Option<LivingRef>,
        can_glide: bool,
        glide: &mut Option<bool>,
    ) {
        self.fire_item_can_glide(stack, entity, can_glide, glide);
    }

    /// Whether the stack in `slot` glides: `canGlideUsing`, or the parts'
    /// `item_can_glide` answer when one is given. `slot` is an `EquipmentSlot`
    /// name.
    pub(in crate::game) fn glide_allowed(&mut self, stack: &ItemStack, slot: &str) -> bool {
        let data = crate::item_sync::can_glide_using(stack, slot, self.res.items());
        // A logical client only predicts the glide: answer with vanilla's
        // and let the server's eligibility (and its wear candidates, which
        // run here on the server) hear the part instead.
        if self.remote.is_some()
            || !mod_api::__private::has_part_hook(mod_api::HookId::ItemCanGlide)
        {
            return data;
        }
        let entity = self.effect_living_ref(None);
        let mut glide = None;
        self.native_item_can_glide(stack, entity, data, &mut glide);
        glide.unwrap_or(data)
    }
}
