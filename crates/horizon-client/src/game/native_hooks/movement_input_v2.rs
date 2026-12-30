use super::*;

impl Game<'_> {
    /// Local player movement input, before `native_movement_input`, with sprint
    /// left to the game.
    pub(in crate::game) fn native_movement_input_v2(
        &self,
        call: mod_api::__private::MovementInputV2Call<'_>,
    ) {
        self.fire_movement_input_v2(call);
    }
}
