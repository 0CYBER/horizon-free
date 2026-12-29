use super::*;

impl Game<'_> {
    /// `native_menu_quick_move` with a stack that can end up empty: `stack` starts as a copy of
    /// what the clicked slot holds, and the slot of a click a mod took (`handled`) then holds what
    /// is left there, nothing for `None`. Asked before `native_menu_quick_move`, which is asked
    /// only when no mod took the click here. Server-side.
    pub(in crate::game) fn native_menu_quick_move_v2(
        &mut self,
        pos: [i32; 3],
        entity: &mut ModBlockEntity,
        container_slots: usize,
        slot: usize,
        stack: &mut Option<mod_api::ItemStack>,
        handled: &mut bool,
    ) {
        self.fire_menu_quick_move_v2(pos, entity, container_slots, slot, stack, handled);
    }
}
