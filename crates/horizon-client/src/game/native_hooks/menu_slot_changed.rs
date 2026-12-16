use super::*;

#[allow(dead_code)] // Firing call site lands in a follow-up PR.
impl Game<'_> {
    /// Non-result slots of an open mod menu changed, on the server. One batch
    /// per action in ascending slot order, carrying the viewing player, the
    /// backing block position where there is one, and a read-only snapshot
    /// after the change. Listeners answer with result-slot writes applied
    /// atomically and never reported again.
    pub(in crate::game) fn native_menu_slot_changed(
        &mut self,
        player: u128,
        menu: &str,
        pos: Option<[i32; 3]>,
        changed: &[i32],
        snapshot: &[Option<ItemStack>],
        result_writes: &mut Vec<(i32, Option<ItemStack>)>,
    ) {
        self.fire_menu_slot_changed(player, menu, pos, changed, snapshot, result_writes);
    }
}
