use super::*;

impl Game<'_> {
    /// The local player's attack/use input for one client tick, before the
    /// engine consumes it: `vanilla` carries the engine's current values and
    /// `held_repeat` identifies the second dispatch of the same client tick.
    /// `input` starts as `None`; a listener's `Some` installs the replacement.
    pub(in crate::game) fn native_client_click_input(
        &mut self,
        call: mod_api::__private::ClientClickInputCall<'_>,
    ) {
        // The integrated server also drains guest input, but this is a client
        // hook: only the window that owns the physical/toggle input may alter
        // it or advance a mod's client-side periodic state.
        if !self.is_logical_server() {
            self.fire_client_click_input(call);
        }
    }
}
