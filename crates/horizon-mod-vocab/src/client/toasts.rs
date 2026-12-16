//! A client mod's own toast (`SystemToast.add` and `addOrUpdate`): what it
//! shows, and why it was not accepted.

use crate::{Text, TextFormError};

/// A system toast of a mod's own: a yellow title over an optional white
/// description (`SystemToast`). Text wider than 200 GUI pixels wraps.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ModToast {
    /// The title, yellow unless its own style colours it.
    pub title: Text,
    /// The lines under the title, white unless styled. None shows the title alone.
    pub description: Option<Text>,
    /// Milliseconds it stays once fully in (`SystemToastId.displayTime`), scaled by the player's
    /// Notification Time option. None is vanilla's 5000.
    pub display_time: Option<u32>,
    /// The replace token (`SystemToast.addOrUpdate`): while the calling mod's toast with the same
    /// token waits or is shown, that toast takes the new title, description and display time, and
    /// its time starts again. Two mods' tokens never meet. None always adds a toast.
    pub token: Option<String>,
}

impl ModToast {
    /// A toast with this title alone, vanilla's display time and no token.
    pub fn new(title: Text) -> Self {
        Self {
            title,
            description: None,
            display_time: None,
            token: None,
        }
    }
    /// With this text under the title.
    pub fn description(mut self, description: Text) -> Self {
        self.description = Some(description);
        self
    }
    /// Shown for this many milliseconds.
    pub fn display_time(mut self, milliseconds: u32) -> Self {
        self.display_time = Some(milliseconds);
        self
    }
    /// Replacing the mod's toast that has the same token.
    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }
}

/// Why `ToastsClientHost::add_toast` did not accept a toast. Nothing was queued
/// in any case; each cause has its own name.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum AddToastError {
    /// The title or the description was refused at the boundary (too deep, a bad NBT path).
    Text(TextFormError),
    /// No client shows toasts here: a server's thread, or no game backend.
    Unavailable,
}

impl From<TextFormError> for AddToastError {
    fn from(error: TextFormError) -> Self {
        Self::Text(error)
    }
}

impl std::fmt::Display for AddToastError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(error) => write!(f, "the component was refused: {error:?}"),
            Self::Unavailable => f.write_str("no client shows toasts here"),
        }
    }
}

impl std::error::Error for AddToastError {}

impl crate::NoBackend for AddToastError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}
