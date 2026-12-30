//! Values for `Hooks::screen_controls` and retained controls' draw calls.

/// The control's interaction, including its current value where available. Positions are GUI pixels.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ScreenControlKind {
    /// A pressable button.
    Button,
    /// A text field, without its value.
    Field,
    /// A horizontal slider.
    Slider {
        /// Normalised position, from zero to one.
        value: f32,
        /// Handle centre at zero and distance it travels, in pixels.
        track: [f32; 2],
    },
    /// A focusable list entry.
    Row,
    /// A container slot.
    Slot,
    /// One tab in a group.
    Tab {
        /// Whether this entry is selected.
        selected: bool,
    },
    /// A check box.
    Checkbox {
        /// The current check state.
        checked: bool,
    },
    /// A button cycling through named values.
    Cycle {
        /// Zero-based position.
        index: usize,
        /// Total choices.
        count: usize,
    },
    /// An item of a retained selection list.
    ListRow {
        /// Zero-based position.
        index: usize,
        /// Total entries, including those outside the viewport.
        count: usize,
        /// Whether this entry is selected.
        selected: bool,
    },
    /// A labelled image button.
    Icon,
    /// A vertical scrolling panel.
    Panel {
        /// Current vertical scroll offset in pixels.
        amount: f32,
        /// Greatest scroll offset in pixels.
        max: f32,
    },
}

/// One read-only entry from the current frame's registered widgets and focus targets.
/// It never contains an edit box's text buffer.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ScreenControl {
    /// Opaque for this opening of the screen, independent of geometry.
    pub id: u64,
    /// The registered name or the control tree's disambiguated label slug / target name.
    pub name: String,
    /// Interaction and current state.
    pub kind: ScreenControlKind,
    /// Visible caption or accessible name, if registered.
    pub label: Option<String>,
    /// `[x, y, width, height]` in GUI pixels.
    pub rect: [f32; 4],
    /// Whether input is enabled.
    pub active: bool,
    /// Whether the drawer, controller or narrator reports focus.
    pub focused: bool,
    /// Whether the pointer is inside the visible rectangle.
    pub hovered: bool,
}

impl ScreenControl {
    /// A snapshot of a registered control, initially neither hovered nor focused.
    pub fn new(id: u64, name: String, kind: ScreenControlKind, rect: [f32; 4]) -> Self {
        Self {
            id,
            name,
            kind,
            rect,
            label: None,
            active: true,
            focused: false,
            hovered: false,
        }
    }
}

/// A presentation request for one [`ScreenControl`]. It cannot move a control, suppress
/// it, change its action or take input. Colours are ARGB. Both `None` clears the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ControlPresentation {
    /// The live [`ScreenControl::id`] to decorate.
    pub id: u64,
    /// One pixel, inside the registered bounds.
    pub outline: Option<u32>,
    /// Translucent overlay, capped at alpha 64 out of 255.
    pub tint: Option<u32>,
}

impl ControlPresentation {
    /// Clear a previous override, or set `outline` and/or `tint` before pushing it.
    pub fn new(id: u64) -> Self {
        Self {
            id,
            outline: None,
            tint: None,
        }
    }
}

/// How a label fits its box. All modes clip to the box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum LabelLayout {
    /// Left aligned, retaining styles, with the client's normal line breaking.
    Wrap,
    /// The game's centred scrolling button label.
    Scroll,
    /// Plain characters shortened with an ellipsis at the right edge.
    Ellipsis,
}

/// Input state sent with a retained control's draw call. The id belongs to the calling
/// mod and stays the same as the control moves or its value changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct WidgetState {
    /// Identifies the retained group within this mod. Direct drawing defaults to group zero.
    pub group: u64,
    /// Index in the mod's widget group.
    pub id: usize,
    /// Whether the control accepts input.
    pub active: bool,
    /// Whether the pointer is within the control and its enclosing viewport.
    pub hovered: bool,
    /// Whether the widget has keyboard focus.
    pub focused: bool,
}

impl WidgetState {
    /// An active control without hover or focus.
    pub fn new(id: usize) -> Self {
        Self {
            group: 0,
            id,
            active: true,
            hovered: false,
            focused: false,
        }
    }
}

/// A retained widget's appearance and narration. `next` on `widget_control` supplies the
/// cycle's next label. A slider is 20 pixels high, with a four-pixel inset at each end.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum WidgetFace {
    /// A check box.
    Checkbox {
        /// The current check state.
        checked: bool,
    },
    /// A button cycling through named values.
    Cycle {
        /// Zero-based position.
        index: usize,
        /// Total choices.
        count: usize,
    },
    /// A horizontal slider.
    Slider {
        /// Normalised position, from zero to one.
        value: f32,
        /// The arrow keys adjust the value.
        editing: bool,
        /// The slider has captured a pointer press.
        dragging: bool,
    },
    /// A focusable list entry.
    Row {
        /// Zero-based position.
        index: usize,
        /// Total entries, including those outside the viewport.
        count: usize,
        /// Whether this entry is selected.
        selected: bool,
    },
    /// A labelled image button.
    Icon,
    /// A vertical scrolling panel.
    Panel {
        /// Current vertical scroll offset in pixels.
        amount: f32,
        /// Greatest scroll offset in pixels.
        max: f32,
    },
    /// The scrollbar and scroll area of a selection list, not another focus stop.
    Scrollbar {
        /// Current vertical scroll offset in pixels.
        amount: f32,
        /// Greatest scroll offset in pixels.
        max: f32,
    },
}
