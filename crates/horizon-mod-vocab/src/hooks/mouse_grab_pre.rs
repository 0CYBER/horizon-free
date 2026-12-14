//! The `mouse_grab_pre` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The game is about to grab the mouse pointer (`MouseHandler.grabMouse`):
    /// the pointer is free now, the window can grab it now, and this grab
    /// takes it for the world, for a grabbing mod screen, or for a mod's
    /// `set_mouse_grabbed(true)`. Set `canceled` and it stays free: no grab,
    /// no warp to the window's centre and no held keys restored. It fires
    /// once per free to grabbed change, not for a grab of an already grabbed
    /// pointer, not for a release, and not when the window cannot grab now
    /// (unfocused, the title screen, or a screen that keeps the pointer);
    /// a grab wish kept for the focus's return asks again then. A mod that
    /// keeps the pointer free while it looks around, edits a HUD or runs
    /// free-look cancels here, or releases with `set_mouse_grabbed(false)`.
    /// Client-side.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (NeoForge has no mouse grab event; mods patch MouseHandler.grabMouse)",
        cancellable = true
    )]
    fn mouse_grab_pre();
}
