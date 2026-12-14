use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// Before `MouseHandler.grabMouse`: `canceled` keeps the pointer free.
    pub(in crate::game) fn native_mouse_grab_pre(&self, canceled: &mut bool) {
        self.fire_mouse_grab_pre(canceled);
    }
}
