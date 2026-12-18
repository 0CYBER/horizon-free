//! The `screen_widget_click` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A left click on widget `id` that `owner` added to `screen` in `screen_widgets`: return
    /// `Some(true)` to consume the click so the screen below does not act on it, or `None` /
    /// `Some(false)` to let it through. Only the owning mod is called. Client-side.
    #[hook(
        side = "client",
        contract = "replace",
        out = "handled",
        answered_by = "mod",
        owner = "owner",
        neoforge = "none (Horizon screen widget hook)"
    )]
    fn screen_widget_click();
}
