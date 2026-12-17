use super::*;

impl Game<'_> {
    /// Non-result input slots of a backed blockless mod menu changed: called once per
    /// committed click or backing write with the batched changes in ascending slot order
    /// and a read-only snapshot of the menu; any writes collected are validated and applied
    /// inside the same transaction.
    #[inline(never)]
    pub(in crate::game) fn native_menu_slot_changed(
        &self,
        call: mod_api::__private::MenuSlotChangedCall<'_>,
    ) {
        self.fire_menu_slot_changed(call);
    }
}
