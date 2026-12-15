use super::*;

impl Game<'_> {
    /// A changed state in a loaded column of the client level, after the write.
    pub(in crate::game) fn native_client_block_changed(
        &self,
        dimension: &str,
        pos: BlockPos,
        old: BlockStateId,
        new: BlockStateId,
        predicted: bool,
    ) {
        self.fire_client_block_changed(dimension, pos, old, new, predicted);
    }

    /// One block event can write the same cell twice (a piston destroys a
    /// torch before placing its arm). Expose each result to level reads in
    /// its own callback without rewinding the client's world.
    pub(in crate::game) fn deferred_client_block_changed(
        &self,
        pos: BlockPos,
        old: BlockStateId,
        new: BlockStateId,
    ) {
        type Notice = Option<([i32; 3], BlockStateId)>;
        struct Restore<'a>(&'a std::cell::Cell<Notice>, Notice);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        let slot = &self.client_block_notice;
        let _restore = Restore(slot, slot.replace(Some(([pos.x, pos.y, pos.z], new))));
        self.client_block_changed(pos, old, new, false);
    }

    pub(in crate::game) fn client_block_changed(
        &self,
        pos: BlockPos,
        old: BlockStateId,
        new: BlockStateId,
        predicted: bool,
    ) {
        if let Some(dimension) = self.remote.as_ref().and_then(|r| r.heard_level.as_deref()) {
            self.native_client_block_changed(dimension, pos, old, new, predicted);
        }
    }
}
