//! Thin wrapper over `horizon_client_gameplay::graphics_tuning`.
use horizon_client::settings::Settings;
pub(crate) use horizon_client_gameplay::graphics_tuning::exit_if_supervisor_is_gone;
pub(super) use horizon_client_gameplay::graphics_tuning::{action, running, title_redraw, view};
use std::path::Path;

/// Called once a normal title-screen renderer has selected an adapter.
pub(super) fn ready_at_title(resources: &Path, settings: &Settings) {
    horizon_client_gameplay::graphics_tuning::ready_at_title(
        super::Game::game_dir(),
        super::Game::options_path(),
        resources,
        settings,
        cfg!(feature = "horizon-extras"),
    );
}
