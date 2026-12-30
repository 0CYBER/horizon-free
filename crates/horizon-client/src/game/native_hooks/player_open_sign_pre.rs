use super::*;

impl Game<'_> {
    /// A server player is about to be granted edit access to one side of a sign.
    pub(in crate::game) fn native_player_open_sign_pre(
        &mut self,
        player: PlayerRef,
        sign: BlockEntityRef,
        front: bool,
        placed: bool,
        canceled: &mut bool,
    ) {
        self.fire_player_open_sign_pre(player, sign, front, placed, canceled);
    }
}
