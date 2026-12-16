//! The client's toasts, reached by mods.
#![allow(unused_variables)]
use crate::*;

/// Toasts a client mod shows (`ToastManager`).
#[horizon_mod_api_macros::host_area]
pub trait ToastsClientHost {
    /// Side: client.
    /// Adds a system toast of the mod's own (`SystemToast.add`), or replaces the one with the same
    /// [`ModToast::token`] (`SystemToast.addOrUpdate`). `Ok` means accepted, not yet shown: on the
    /// next frame a new toast goes through `toast_add` as `ToastKind::Mod`, where any mod may edit
    /// or cancel it, then takes a free slot as the game's toasts do, or waits in order for one.
    /// A replacement fires no `toast_add`. Turning the mod off drops its toasts that are not on
    /// screen yet. Refused with nothing queued, by name, as [`AddToastError`] lists. Available from
    /// client setup on, on native and wasm alike, from read-only hooks too.
    #[access(ClientSetup)]
    #[game_method(add_mod_toast)]
    fn add_toast(&self, toast: ModToast) -> Result<(), AddToastError>;
}
