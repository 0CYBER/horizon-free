use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A left click on widget `id` that `owner` added to `screen` in `screen_widgets`: return
    /// `Some(true)` to consume the click so the screen below does not act on it, or `None` /
    /// `Some(false)` to let it through. Only the owning mod is called. Client-side.
    pub(in crate::game) fn native_screen_widget_click(
        &self,
        screen: &ScreenView<'_>,
        owner: &str,
        id: &str,
        handled: &mut Option<Answered<bool>>,
    ) {
        self.fire_screen_widget_click(screen, owner, id, handled);
    }
}
