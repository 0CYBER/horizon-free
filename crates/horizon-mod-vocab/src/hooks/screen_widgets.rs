//! The `screen_widgets` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Buttons a mod adds to `screen`, the open vanilla or title screen: push each
    /// [`ScreenWidget`] to `widgets`. The game draws the buttons over the screen with its own button
    /// art, highlights the one under the mouse, and on a left click over one calls the owning mod's
    /// `screen_widget_click` with its `id`. Asked once a frame while a screen covered by
    /// `screen_render_post` is open and a mod listens, before `screen_render_post` draws. Rectangles
    /// with a non-finite coordinate or a non-positive width or height are ignored. Client-side.
    #[hook(
        side = "client",
        contract = "collect",
        out = "widgets",
        answered_by = "mod",
        cancellable = false,
        neoforge = "none (Horizon screen widget hook)"
    )]
    fn screen_widgets();
}
