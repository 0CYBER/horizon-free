use super::*;

impl Game<'_> {
    /// Adjust the shared vanilla HUD status-row and contextual-bar decisions for this frame.
    pub(in crate::game) fn native_hud_status_layout(
        &mut self,
        call: mod_api::__private::HudStatusLayoutCall<'_>,
    ) {
        self.fire_hud_status_layout(call);
    }
}
