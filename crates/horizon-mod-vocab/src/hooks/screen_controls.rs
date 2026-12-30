//! The frame's control tree after built-in and mod drawing.

pub trait Hooks {
    /// `controls` is a read-only slice of this frame's registered controls after
    /// `screen_render_post`, including mod screens. Push [`ControlPresentation`] to
    /// `presentation` to decorate an existing control, or an empty one to clear it.
    /// A request survives layout changes until the screen closes. Only current ids
    /// are accepted. The game keeps up to 64 decorations. The last write wins.
    /// No change here affects focus, hit testing, messages or actions.
    #[hook(
        side = "client",
        contract = "collect",
        out = "presentation",
        cancellable = false,
        neoforge = "none (Horizon screen controls)"
    )]
    fn screen_controls();
}
