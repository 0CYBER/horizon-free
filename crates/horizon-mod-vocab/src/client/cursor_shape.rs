//! The mouse cursor shapes a mod's drawing asks for.

/// A mouse cursor shape for [`crate::DrawContext::request_cursor`]: vanilla's `CursorTypes`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum CursorShape {
    /// `CursorTypes.ARROW`: the normal pointer, what a frame shows when nothing asks.
    #[default]
    Arrow,
    /// `CursorTypes.IBEAM`: over a text field that takes input.
    Ibeam,
    /// `CursorTypes.CROSSHAIR`: picking a point, as on a map or a colour square.
    Crosshair,
    /// `CursorTypes.POINTING_HAND`: over a button or a link.
    PointingHand,
    /// `CursorTypes.RESIZE_NS`: an edge or scroller dragged up and down.
    ResizeNs,
    /// `CursorTypes.RESIZE_EW`: an edge or slider dragged left and right.
    ResizeEw,
    /// `CursorTypes.RESIZE_ALL`: something dragged in any direction.
    ResizeAll,
    /// `CursorTypes.NOT_ALLOWED`: over a control that is off.
    NotAllowed,
}
