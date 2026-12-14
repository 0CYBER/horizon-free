use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// Files dropped onto the window during one event-loop pass while a screen is open
    /// (vanilla's `Screen.onFilesDrop`).
    pub(in crate::game) fn native_screen_files_dropped(
        &self,
        screen: &ScreenView<'_>,
        paths: &[std::path::PathBuf],
    ) {
        self.fire_screen_files_dropped(screen, paths);
    }
}
