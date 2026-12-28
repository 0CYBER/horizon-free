use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The `render_tooltip_transform` hook point.
    pub(in crate::game) fn native_render_tooltip_transform(
        &self,
        call: mod_api::__private::RenderTooltipTransformCall<'_>,
    ) {
        self.fire_render_tooltip_transform(call);
    }
}
