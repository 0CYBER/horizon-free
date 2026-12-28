//! The `render_tooltip_transform` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A tooltip that `render_tooltip_pre` let through, placed by the tooltip positioner: scale it,
    /// or move it where the positioner would not. `x`, `y`, `width` and `height` are its content box
    /// in GUI pixels (the frame's sprites reach up to 12 further on every side; vanilla's own art
    /// paints about 4 of them), and `screen_width` and `screen_height` the screen's size. `stack` is
    /// the item it describes, `None` for a text tooltip. The whole tooltip (frame, text, images and
    /// the bundle's selected name) is scaled by `scale` about `(x, y)` and then moved by `offset`,
    /// in GUI pixels; nothing keeps it on screen afterwards. `scale` starts as 1 and `offset` as
    /// `[0.0, 0.0]`. A scale that is not finite or not above 0 is taken as 1, and an offset that is
    /// not finite as `[0.0, 0.0]`. Asked each frame a tooltip shows, only while a mod listens. What
    /// a mod draws itself in `render_tooltip_pre` is not moved. Client-side.
    #[notes = r##"## Tooltip scale and scroll

`render_tooltip_transform` scales a tooltip about its top left and then moves it, after the positioner has placed it, so `x`, `y`, `width` and `height` tell how far it reaches: `y + (height + 12) * scale + offset[1]` is where its frame can end: the sprites reach 12 past the box, though vanilla's own art paints only about 4 of them. Hear the wheel with `screen_mouse_scrolled_pre` and cancel it while a tooltip that is too tall is showing, keep your own scroll position, and reset it when `stack` changes. With no listener a tooltip pays one `listened` check."##]
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (Java mods push a pose around the tooltip from RenderTooltipEvent.Pre or mix into GuiGraphics)",
        cancellable = false
    )]
    fn render_tooltip_transform(
        stack: Option<&ItemStack>,
        screen_width: i32,
        screen_height: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        scale: &mut f32,
        offset: &mut [f32; 2],
    );
}
