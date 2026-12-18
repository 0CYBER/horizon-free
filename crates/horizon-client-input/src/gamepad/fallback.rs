//! The engine's extension point for a fallback pad backend (docs/layers.md).
//
//! A platform crate implements [`FallbackBackend`] and [`register`]s it before the game
//! runs; the engine's pad code reads it through [`backend`]. With none registered,
//! the engine has no fallback and reads only gilrs' pads.

use horizon_hooks::input::Slot;

use super::PadState;

/// A pad backend the engine can fall back to when gilrs lists a pad but never feeds it
/// events. The platform implements it; the engine reads it.
pub trait FallbackBackend: Sync {
    /// The first available pad's state and name, or `None` if none reports one.
    fn poll(&self) -> Option<(PadState, Option<String>)>;
    /// The one log line when the fallback takes over, naming the controller it reads.
    fn log_adopted(&self, name: Option<&str>);
}

static BACKEND: Slot<dyn FallbackBackend> = Slot::new();

/// Registers the fallback backend, before the game runs (as `horizon_hooks::register`).
/// The first one registered is used.
pub fn register(backend: &'static dyn FallbackBackend) -> Result<(), horizon_hooks::TooLate> {
    BACKEND.register(backend)
}

/// The registered fallback backend, `None` with none.
pub fn backend() -> Option<&'static dyn FallbackBackend> {
    BACKEND.get()
}
