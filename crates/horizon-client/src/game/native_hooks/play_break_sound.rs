use super::*;
use horizon_core::position::BlockPos;

impl Game<'_> {
    /// Asks subscribing client block parts for `state` at `pos` whether they handle the
    /// block's break sound (`IClientBlockExtensions.playBreakSound`). Only asked on the
    /// client window, never on a server thread. Returns `true` when cancelled.
    pub(in crate::game) fn mod_play_break_sound(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> bool {
        if !self.native_window()
            || !mod_api::__private::has_scoped_hook(mod_api::HookId::PlayBreakSound)
        {
            return false;
        }
        let mut cancel = false;
        self.native_play_break_sound(super::fire::PlayBreakSoundCall {
            state,
            pos: BlockPos::new(pos[0], pos[1], pos[2]),
            cancel: &mut cancel,
        });
        cancel
    }

    pub(in crate::game) fn native_play_break_sound(
        &mut self,
        call: super::fire::PlayBreakSoundCall<'_>,
    ) {
        self.fire_play_break_sound(call);
    }
}
