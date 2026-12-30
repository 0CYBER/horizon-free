use super::*;

impl Game<'_> {
    /// Completion effects, after progress has been recorded.
    pub(in crate::game) fn native_player_advancement_effects(
        &mut self,
        player: PlayerRef,
        advancement: &Identifier,
        canceled: &mut bool,
    ) {
        self.fire_player_advancement_effects(player, advancement, canceled);
    }
}
