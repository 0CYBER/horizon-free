use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A server drops resource pack `pack`, or all of them: set `cancel` to keep
    /// it. Client-side.
    pub(in crate::game) fn native_server_resource_pack_pop(
        &mut self,
        pack: Option<u128>,
        cancel: &mut bool,
    ) {
        self.fire_server_resource_pack_pop(pack, cancel);
    }
}
