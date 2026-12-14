//! The `screen_files_dropped` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// One or more files were dropped onto the game window while a screen is
    /// open (vanilla's `Screen.onFilesDrop`, invoked from `MouseHandler.onDrop`):
    /// `screen` is the open screen (built the same way as the `screen_mouse_*`
    /// and `screen_key_*` hooks) and `paths` is the whole list of dropped file
    /// paths collected during this event-loop pass, in OS delivery order.
    ///
    /// Observe-only: there is no cancel and no handled flag, so built-in
    /// pack-drop handling on the resource-pack and Create New World screens
    /// still runs unchanged. Paths are passed as the OS provided them
    /// (`PathBuf`), so non-UTF-8 paths pass through intact. The engine reads no
    /// file and sends no packet.
    ///
    /// Fires once per event-loop pass (`about_to_wait` / `Game::idle`) when a
    /// screen covered by the screen hooks is open (vanilla screens, title modes,
    /// active book or sign editors, or a mod's own screen) and a mod listens.
    /// Nothing is collected when no mod listens, and a drop with no screen open
    /// (or on connect, loading, or modal prompt screens) fires nothing.
    ///
    /// Not on wasm: dropped entries are OS file-system paths (`PathBuf`), which a sandboxed wasm mod cannot open.
    #[notes = r##"## Files dropped onto the window

`screen_files_dropped(screen, paths)` runs once per event-loop pass (at the
`about_to_wait` step) with the whole list of file paths dropped onto the window
during that pass, in OS delivery order, for the screen open at that moment
(vanilla's `Screen.onFilesDrop` from `MouseHandler.onDrop`). It covers the same
screens as the `screen_mouse_*` and `screen_key_*` hooks: vanilla screens, title
modes, active book or sign editors, and a mod's own screen. It is observe-only
with no cancel or handled flag: built-in pack-drop handling still runs
unchanged. Paths are passed as `PathBuf`s without UTF-8 conversion; the engine
reads no file and sends no packet. Nothing is collected when no mod listens, and
a drop with no screen open (or on connect, loading, or modal prompts) fires
nothing."##]
    #[hook(side = "client", contract = "listen", cancellable = false)]
    fn screen_files_dropped();
}
