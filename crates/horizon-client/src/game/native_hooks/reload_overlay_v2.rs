use super::*;

impl Game<'_> {
    /// Offer an active loading overlay frame (`ResourceReload`, `ShaderCompile`, or `Preview`)
    /// to `reload_overlay_v2` listeners before `reload_overlay` v1 and the stock painter.
    pub(in crate::game) fn native_reload_overlay_v2(
        &self,
        state: mod_api::ReloadOverlayState,
        line: &str,
        draw: &mut HudBatch,
        replacement: &mut Option<mod_api::ReloadOverlayReplacement>,
    ) {
        self.fire_reload_overlay_v2(state, line, draw, replacement);
    }
}
