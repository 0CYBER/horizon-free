//! The `screen_init_pre` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A screen is about to finish initializing, before `screen_init_post`
    /// and `screen_init_post_v2` for the same open or resize
    /// (`ScreenEvent.Init.Pre`). Fires after `screen_opening` and
    /// `screen_closing`, once per initialization dispatch, with read-only
    /// access to the screen's view. A listener that shows its own widgets
    /// fills its mod-owned widget group here and draws it from a
    /// render-stage hook such as `screen_render_pre`; the host surface
    /// offers no widget attachment. It cannot cancel or replace the
    /// screen; that is `screen_opening`.
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "ScreenEvent.Init.Pre",
        cancellable = false
    )]
    fn screen_init_pre();
}
