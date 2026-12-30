use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The change from dimension `from` to `to` is about to show its loading
    /// screen: set `cancel` to leave it undrawn. Client-side.
    pub(in crate::game) fn native_level_loading_screen(
        &mut self,
        from: &str,
        to: &str,
        reason: mod_api::DimensionTransitionReason,
        cause: mod_api::DimensionTransitionCause,
        cancel: &mut bool,
    ) {
        self.fire_level_loading_screen(from, to, reason, cause, cancel);
    }
}
