//! Folders a client mod may ask the desktop to open.

/// A folder a client mod may open in the desktop's file manager through
/// [`crate::ClientHost::open_folder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ClientFolder {
    /// The calling mod's own folder under `config/` (`config/<mod id>/`),
    /// matching [`crate::Host::config_files`].
    Config,
    /// The calling mod's own bulk data folder under `horizon-mod-data/`
    /// (`horizon-mod-data/<mod id>/`), matching [`crate::Host::data_files`].
    Data,
    /// The player's `screenshots/` folder (where F2 and
    /// [`crate::ClientHost::request_screenshot`] save screenshots).
    Screenshots,
}
