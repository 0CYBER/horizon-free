//! Retained controls for a mod's own screens (`ClientHost::mod_screen_open`), kept by the
//! mod and driven by the screen hooks it already listens to: draw them in
//! `screen_render_post`, and hand them the presses, releases, drags, keys and typed characters of
//! `screen_mouse_button_pressed_pre`, `screen_mouse_button_released_pre`,
//! `screen_mouse_dragged_pre`, `screen_mouse_scrolled_pre`, `screen_key_pressed_pre` and
//! `screen_char_typed_pre`. Each input
//! call answers an [`Outcome`](crate::client::widgets::Outcome): set the hook's `canceled` when it
//! [`Outcome::handled`](crate::client::widgets::Outcome::handled) the input.
//!
//! The game draws the controls with its own sprites, labels and caret, records them for
//! narration and controller focus, and gives text fields the same editing core as the
//! game's own ([`TextEdit`](crate::TextEdit)). Widget state and editing logic live in the mod.
//! Only native builds connect the text fields' Copy, Cut and Paste shortcuts to the system clipboard.
//!
//! ```
//! use mod_api::client::widgets::{Button, Outcome, TextField, Widgets};
//! use mod_api::Text;
//! let mut widgets = Widgets::new();
//! let name = widgets.add_text_field(TextField::new([20.0, 20.0, 150.0, 20.0], 32));
//! let done = widgets.add_button(Button::new([20.0, 50.0, 150.0, 20.0], Text::literal("Done")));
//! widgets.text_field_mut(name).unwrap().set_value("Steve");
//! assert_eq!(widgets.text_field(name).unwrap().value(), "Steve");
//! assert!(widgets.button(done).unwrap().active);
//! ```
use crate::{ClientHost, DrawContext, SoundPlay, Text, WidgetState};
use std::sync::Arc;

#[path = "widgets_controls.rs"]
mod controls;
pub use controls::{
    Checkbox, CycleButton, Icon, Image, Label, ScrollPanel, SelectionList, Slider, inscribed_sprite,
};
#[path = "widgets_text_edit.rs"]
mod text_edit;
pub use text_edit::{
    EditKey, TextEdit, byte_index, char_len, filter_text, is_allowed_chat_character,
    java_whitespace, multiline_word_position, utf16_len, utf16_prefix, word_position,
};

/// GLFW's Shift bit in the screen hooks' `modifiers`.
const SHIFT: u32 = 1;
/// GLFW's Control bit.
const CONTROL: u32 = 2;
/// GLFW's Super bit: the edit modifier on macOS (`Minecraft.ON_OSX`).
const SUPER: u32 = 8;
/// `MouseHandler`'s double click: a second press of the same button within 250 ms.
const DOUBLE_CLICK_MS: u64 = 250;
/// `EditBox`'s caret blinks on and off every 300 ms from when it last moved.
const BLINK_MS: u64 = 300;
/// `EditBox.textColor` and `textColorUneditable`.
const TEXT_COLOR: u32 = 0xFFE0_E0E0;
const TEXT_COLOR_INACTIVE: u32 = 0xFF70_7070;

/// A widget of a [`Widgets`] group, as it answered when added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
// exhaustive: an index into its group; mods only compare and pass it back
#[derive(horizon_mod_api_macros::Wire)]
pub struct WidgetId(usize);

/// What a widget made of an input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum Outcome {
    /// No widget took it: leave the hook's `canceled` alone.
    Ignored,
    /// A widget took it (a focus change, a caret move, a drag) with nothing else to report.
    Handled,
    /// The button was pressed: a left click, or Enter or Space while it has the focus.
    Pressed(WidgetId),
    /// The control's value changed (including pointer and keyboard changes to a slider).
    Changed(WidgetId),
    /// Enter in the text field, or activation of the selected list row.
    Submitted(WidgetId),
    /// A slider's captured left press ended, even outside the track. Once per release,
    /// never for keyboard nudges. Read the final value with `Widgets::slider`.
    #[wire(since = 9, absent = Self::Handled)]
    Settled(WidgetId),
}

impl Outcome {
    /// Whether a widget took the input, so the hook should set `canceled`.
    pub fn handled(self) -> bool {
        self != Self::Ignored
    }
}

/// Custom GUI atlas sprites for a [`Button`], plus an optional label-only offset.
///
/// Any omitted or unresolved state sprite falls back to `normal`, and if `normal` is also missing
/// from the GUI atlas the button falls back to the vanilla nine-slice sprite for its current state.
/// Custom sprites stretch across the button rectangle as a single quad, ignoring any nine-slice
/// metadata on the atlas entry.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ButtonSprites {
    /// Sprite drawn when the button is active and neither hovered nor focused, and fallback when
    /// `highlighted` or `disabled` is unset or unknown in the GUI atlas.
    pub normal: String,
    /// Sprite drawn when the button is active and hovered or focused; `None` falls back to
    /// `normal`.
    pub highlighted: Option<String>,
    /// Sprite drawn when the button is inactive; `None` falls back to `normal`.
    pub disabled: Option<String>,
    /// Label-only offset `[dx, dy]` in GUI pixels. Moves only the drawn label, not the button
    /// rectangle, hitbox, or overflow clip. Ignored if either coordinate is non-finite.
    pub label_offset: [f32; 2],
}

impl ButtonSprites {
    /// Custom button art with `normal` as its sprite, no per-state overrides, and zero label
    /// offset.
    pub fn new(normal: impl Into<String>) -> Self {
        Self {
            normal: normal.into(),
            highlighted: None,
            disabled: None,
            label_offset: [0.0, 0.0],
        }
    }
}

/// A push button (`Button`): a label on the game's `widget/button` sprite, or custom GUI atlas
/// sprites when [`Button::sprites`] is set.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct Button {
    /// Where it is, `[x, y, width, height]` in GUI pixels (vanilla's are 20 high).
    pub rect: [f32; 4],
    /// Its label, centred and scrolled when it doesn't fit.
    pub label: Text,
    /// An inactive button is greyed out, takes no press and is skipped by Tab.
    pub active: bool,
    /// Optional custom GUI atlas sprites and label offset; `None` draws the vanilla nine-slice
    /// button art.
    pub sprites: Option<ButtonSprites>,
}

impl Button {
    /// An active button with vanilla `widget/button` art.
    pub fn new(rect: [f32; 4], label: Text) -> Self {
        Self {
            rect,
            label,
            active: true,
            sprites: None,
        }
    }
}

type TextFormatterFn = dyn Fn(&str, usize) -> String + Send + Sync;

/// Display-only transform for a [`TextField`]'s drawn and narrated text.
#[derive(Clone)]
struct TextFormatter(Arc<TextFormatterFn>);

impl std::fmt::Debug for TextFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<formatter>")
    }
}

impl PartialEq for TextFormatter {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A single-line text field (`EditBox`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: holds a display formatter closure; mod-side state, only TextFieldView crosses
pub struct TextField {
    /// Where it is, `[x, y, width, height]` in GUI pixels (vanilla's are 20 high).
    pub rect: [f32; 4],
    /// The text, cursor and selection.
    pub edit: TextEdit,
    /// An inactive field shows its text greyed out, takes no input and is skipped by Tab.
    pub active: bool,
    /// Drawn on the `widget/text_field` sprite with a 4-pixel margin; without, the bare text.
    pub bordered: bool,
    /// The text's colour, ARGB (`EditBox.setTextColor`).
    pub text_color: u32,
    /// Grey text shown after the end of the text (`EditBox.setSuggestion`).
    pub suggestion: Option<String>,
    /// What the narrator calls it (`EditBox`'s message: `<message> edit box: <text>`).
    pub message: String,
    /// The first character shown, as the game left it after the last draw.
    scroll: usize,
    /// The x of each shown character boundary after the last draw.
    edges: Vec<f32>,
    /// `host.millis()` when the caret last moved: it blinks from there.
    moved_at: u64,
    /// Optional display-only formatter for drawn and narrated text (`EditBox.setFormatter`).
    formatter: Option<TextFormatter>,
}

impl TextField {
    /// An empty, active, bordered field that takes up to `max_length` characters.
    pub fn new(rect: [f32; 4], max_length: usize) -> Self {
        Self {
            rect,
            edit: TextEdit::new(max_length),
            active: true,
            bordered: true,
            text_color: TEXT_COLOR,
            suggestion: None,
            message: String::new(),
            scroll: 0,
            edges: Vec::new(),
            moved_at: 0,
            formatter: None,
        }
    }

    /// The text.
    pub fn value(&self) -> &str {
        &self.edit.value
    }

    /// `EditBox.setValue`: the text, cut to the maximum length, with the cursor at its end.
    pub fn set_value(&mut self, value: &str) {
        self.edit.set_value(value);
        self.scroll_to_cursor();
    }

    /// `EditBox.setFormatter`: sets a display-only transform applied to the drawn and narrated
    /// text (for example, masking passwords with `*`). Storage ([`Self::value`], [`Self::edit`]),
    /// editing, and clipboard shortcuts keep the real text.
    ///
    /// The cursor, selection, scroll and clicks count characters, so the formatter must answer
    /// one character for each one it is given. A longer answer is cut to that length and a
    /// shorter one is filled out with `*`.
    pub fn set_formatter(
        &mut self,
        formatter: impl Fn(&str, usize) -> String + Send + Sync + 'static,
    ) {
        self.formatter = Some(TextFormatter(Arc::new(formatter)));
    }

    /// Builder form of [`Self::set_formatter`].
    pub fn with_formatter(
        mut self,
        formatter: impl Fn(&str, usize) -> String + Send + Sync + 'static,
    ) -> Self {
        self.set_formatter(formatter);
        self
    }

    /// Removes any display formatter set with [`Self::set_formatter`], drawing and narrating the
    /// stored value verbatim again.
    pub fn clear_formatter(&mut self) {
        self.formatter = None;
    }

    /// The text as drawn and narrated: transformed by the formatter when one is set, otherwise
    /// the stored value verbatim.
    pub fn formatted_value(&self) -> String {
        match &self.formatter {
            Some(formatter) => (formatter.0)(&self.edit.value, 0)
                .chars()
                .chain(std::iter::repeat('*'))
                .take(char_len(&self.edit.value))
                .collect(),
            None => self.edit.value.clone(),
        }
    }

    /// `EditBox.scrollTo` without the font: back to the cursor when it is left of what shows,
    /// and about a field's width back when it is on the first shown character (all the way, and
    /// the game scrolls forward until the cursor is at the right edge when it draws).
    fn scroll_to_cursor(&mut self) {
        self.scroll = self.scroll.min(char_len(&self.edit.value));
        if self.edit.cursor == self.scroll && self.scroll > 0 {
            self.scroll = 0;
        } else if self.edit.cursor < self.scroll {
            self.scroll = self.edit.cursor;
        }
    }

    /// `EditBox.findClickedPositionInText`: the character boundary under GUI `x`, from the
    /// boundaries the last draw left.
    fn position_at(&self, x: f32) -> usize {
        let x = x.floor();
        let shown = self
            .edges
            .iter()
            .skip(1)
            .take_while(|&&edge| edge <= x)
            .count();
        self.scroll + shown
    }

    /// The caret moved: scroll back to it and restart its blink.
    fn moved(&mut self, now: u64) {
        self.scroll_to_cursor();
        self.moved_at = now;
    }

    /// What the game draws.
    fn view(&self, focused: bool, now: u64) -> TextFieldView {
        let value = self.formatted_value();
        // The game tells a full field (a bar for its caret) from the drawn text's UTF-16
        // length, so move the limit to match whether the stored text fills the field.
        let shown = utf16_len(&value);
        let max_length = if utf16_len(&self.edit.value) >= self.edit.max_length {
            self.edit.max_length.min(shown)
        } else {
            self.edit.max_length.max(shown + 1)
        };
        TextFieldView {
            rect: self.rect,
            value,
            cursor: self.edit.cursor,
            highlight: self.edit.highlight,
            max_length,
            scroll: self.scroll,
            focused,
            caret_shown: focused
                && (now.saturating_sub(self.moved_at) / BLINK_MS).is_multiple_of(2),
            bordered: self.bordered,
            text_color: if self.active {
                self.text_color
            } else {
                TEXT_COLOR_INACTIVE
            },
            suggestion: self.suggestion.clone(),
            message: self.message.clone(),
        }
    }
}

/// A text field as [`DrawContext::widget_text_field`] draws it: the game's `EditBox` look,
/// filled in by [`Widgets`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct TextFieldView {
    /// Where it is, `[x, y, width, height]` in GUI pixels.
    pub rect: [f32; 4],
    /// The text.
    pub value: String,
    /// The cursor and the other end of the selection, in characters.
    pub cursor: usize,
    /// The selection's anchor.
    pub highlight: usize,
    /// The field's maximum length: a full field shows a bar for its caret.
    pub max_length: usize,
    /// The first character shown, from the last draw.
    pub scroll: usize,
    /// It has the keyboard focus: highlighted sprite, caret, narration.
    pub focused: bool,
    /// The caret is in the visible half of its blink.
    pub caret_shown: bool,
    /// On the `widget/text_field` sprite with a 4-pixel margin.
    pub bordered: bool,
    /// The text's colour, ARGB.
    pub text_color: u32,
    /// Grey text after the end of the text.
    pub suggestion: Option<String>,
    /// The narrator's name for it.
    pub message: String,
}

/// What [`DrawContext::widget_text_field`] drew: the first character shown (after scrolling to
/// the cursor) and the GUI x of each shown character boundary, from the start of the shown
/// text to its end, so a press maps to the character it is on.
#[derive(Clone, Debug, PartialEq, Default)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct TextFieldLayout {
    /// The first character shown.
    pub scroll: usize,
    /// The x of each shown character boundary, left to right.
    pub edges: Vec<f32>,
}

impl TextFieldLayout {
    /// The layout a draw answers.
    pub fn new(scroll: usize, edges: Vec<f32>) -> Self {
        Self { scroll, edges }
    }
}

/// A widget of a group.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: holds TextField and its formatter closure; mod-side state
pub enum Widget {
    /// A button.
    Button(Button),
    /// A text field.
    TextField(TextField),
    /// A retained [`Checkbox`].
    Checkbox(Checkbox),
    /// A retained [`CycleButton`].
    CycleButton(CycleButton),
    /// A retained [`Slider`].
    Slider(Slider),
    /// A retained [`SelectionList`].
    SelectionList(SelectionList),
    /// A retained [`ScrollPanel`].
    ScrollPanel(ScrollPanel),
    /// A retained [`Label`].
    Label(Label),
    /// A retained [`Image`].
    Image(Image),
    /// A retained [`Icon`].
    Icon(Icon),
}

/// `AbstractWidget.isMouseOver`.
fn over([x, y, w, h]: [f32; 4], [px, py]: [f32; 2]) -> bool {
    px >= x && py >= y && px < x + w && py < y + h
}

/// Allocated per group, including for copies that can be drawn alongside the original.
#[derive(Debug)]
struct GroupId(u64);

impl Default for GroupId {
    fn default() -> Self {
        use std::hash::{BuildHasher, RandomState};
        // A fresh seed gives this group its own token without a global registry.
        // Zero belongs to direct draws outside a retained group.
        Self(RandomState::new().hash_one(0u8).max(1))
    }
}

impl Clone for GroupId {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// The widgets of one screen in focus order, and which one has the keyboard focus.
/// Keep the group alive across layout changes. Cloning creates an independent group.
#[derive(Clone, Debug, Default)]
// exhaustive: every field is private; mods build it with `Widgets::new`
// no wire: holds Widget; mod-side state
pub struct Widgets {
    group: GroupId,
    widgets: Vec<Widget>,
    focus: Option<usize>,
    /// Capture is independent of keyboard focus: Tab cannot transfer a held drag.
    dragging: Option<usize>,
    bar_y: Option<f32>,
    /// Panel by child index, empty for ordinary unscrolled groups.
    parents: Vec<Option<usize>>,
    /// The last left press's time, for double clicks.
    last_press: Option<u64>,
}

// Snapshot identity is independent of the group's editable state.
impl PartialEq for Widgets {
    fn eq(&self, other: &Self) -> bool {
        self.widgets == other.widgets
            && self.focus == other.focus
            && self.dragging == other.dragging
            && self.bar_y == other.bar_y
            && self.parents == other.parents
            && self.last_press == other.last_press
    }
}

macro_rules! control {
    ($add:ident, $get:ident, $edit:ident, $ty:ident) => {
        /// Add a control, returning its stable index in this group.
        pub fn $add(&mut self, value: $ty) -> WidgetId {
            let id = WidgetId(self.widgets.len());
            self.widgets.push(Widget::$ty(value));
            id
        }

        /// Return this control if its id and type match.
        pub fn $get(&self, id: WidgetId) -> Option<&$ty> {
            match self.widget(id) {
                Some(Widget::$ty(value)) => Some(value),
                _ => None,
            }
        }

        /// Edit this control if its id and type match.
        pub fn $edit(&mut self, id: WidgetId) -> Option<&mut $ty> {
            match self.widgets.get_mut(id.0) {
                Some(Widget::$ty(value)) => Some(value),
                _ => None,
            }
        }
    };
}

impl Widgets {
    /// An empty group.
    pub fn new() -> Self {
        Self::default()
    }

    control!(add_checkbox, checkbox, checkbox_mut, Checkbox);
    control!(
        add_cycle_button,
        cycle_button,
        cycle_button_mut,
        CycleButton
    );
    control!(add_slider, slider, slider_mut, Slider);
    control!(
        add_selection_list,
        selection_list,
        selection_list_mut,
        SelectionList
    );
    control!(
        add_scroll_panel,
        scroll_panel,
        scroll_panel_mut,
        ScrollPanel
    );
    control!(add_label, label, label_mut, Label);
    control!(add_image, image, image_mut, Image);
    control!(add_icon, icon, icon_mut, Icon);

    /// Adds `button` after the others; Tab reaches it in that order.
    pub fn add_button(&mut self, button: Button) -> WidgetId {
        self.widgets.push(Widget::Button(button));
        WidgetId(self.widgets.len() - 1)
    }

    /// Adds `field` after the others; Tab reaches it in that order.
    pub fn add_text_field(&mut self, field: TextField) -> WidgetId {
        self.widgets.push(Widget::TextField(field));
        WidgetId(self.widgets.len() - 1)
    }

    /// The widget `id`.
    pub fn widget(&self, id: WidgetId) -> Option<&Widget> {
        self.widgets.get(id.0)
    }

    /// Button `id`, if it is one.
    pub fn button(&self, id: WidgetId) -> Option<&Button> {
        match self.widgets.get(id.0) {
            Some(Widget::Button(button)) => Some(button),
            _ => None,
        }
    }

    /// Button `id`, to change its label or make it inactive.
    pub fn button_mut(&mut self, id: WidgetId) -> Option<&mut Button> {
        match self.widgets.get_mut(id.0) {
            Some(Widget::Button(button)) => Some(button),
            _ => None,
        }
    }

    /// Text field `id`, if it is one.
    pub fn text_field(&self, id: WidgetId) -> Option<&TextField> {
        match self.widgets.get(id.0) {
            Some(Widget::TextField(field)) => Some(field),
            _ => None,
        }
    }

    /// Text field `id`, to read or set its text.
    pub fn text_field_mut(&mut self, id: WidgetId) -> Option<&mut TextField> {
        match self.widgets.get_mut(id.0) {
            Some(Widget::TextField(field)) => Some(field),
            _ => None,
        }
    }

    /// The widget with the keyboard focus.
    pub fn focused(&self) -> Option<WidgetId> {
        self.focus.map(WidgetId)
    }

    /// Gives `id` the keyboard focus (an inactive widget can't take it), or clears it.
    pub fn set_focus(&mut self, host: &dyn ClientHost, id: Option<WidgetId>) {
        self.focus_index(id.map(|id| id.0), host.millis());
    }

    /// The focused widget while it is active: a widget made inactive after taking the focus
    /// keeps it (Tab moves on from there) but takes no input (`AbstractButton.keyPressed`,
    /// `EditBox.canConsumeInput`).
    fn active_focus(&self) -> Option<usize> {
        self.focus
            .filter(|&i| self.active_at(i) && self.place(i).visible_bounds().is_some())
    }

    fn focus_index(&mut self, index: Option<usize>, now: u64) {
        let index = index.filter(|&i| self.active_at(i));
        if index != self.focus
            && let Some(i) = index
        {
            self.widgets[i].take_focus(now);
            self.reveal(i);
        }
        self.focus = index;
    }

    /// Draws every widget, the one under `mouse` (the screen's `mouse`) or with the focus
    /// highlighted, in the order added. Returns a refusal if a label cannot cross the text boundary.
    pub fn draw(
        &mut self,
        draw: &mut dyn DrawContext,
        host: &dyn ClientHost,
        mouse: [f32; 2],
    ) -> Result<(), crate::text::TextFormError> {
        let now = host.millis();
        for index in 0..self.widgets.len() {
            let place = self.place(index);
            let rect = place.rect;
            if place.visible_bounds().is_none()
                || place.clip.is_some_and(|clip| draw.push_clip(clip).is_err())
            {
                continue;
            }
            let active = self.active_at(index);
            let paint = controls::Paint {
                rect,
                state: WidgetState {
                    group: self.group.0,
                    id: index,
                    active,
                    hovered: place.contains(mouse),
                    focused: active && self.focus == Some(index),
                },
                mouse,
                dragging: self.dragging == Some(index),
            };
            let result = self.widgets[index].paint(draw, paint, now);
            if place.clip.is_some() {
                let _ = draw.pop_clip();
            }
            result?;
        }
        Ok(())
    }

    /// A mouse button went down at `at` (the screen's `mouse`): `Screen.mouseClicked`. Only the
    /// left button clicks widgets (`isValidClickButton`). The widget under it takes the focus
    /// and a button is pressed (with its click sound), or a field's cursor goes there, Shift
    /// extending the selection and a double click selecting the word. A left press over no
    /// widget clears the focus and is `Ignored`.
    pub fn mouse_pressed(
        &mut self,
        host: &dyn ClientHost,
        at: [f32; 2],
        button: i32,
        modifiers: u32,
    ) -> Outcome {
        if button != 0 {
            return Outcome::Ignored;
        }
        let now = host.millis();
        let double = self
            .last_press
            .is_some_and(|then| now.saturating_sub(then) < DOUBLE_CLICK_MS);
        let Some(index) = self.hit(at) else {
            self.focus_index(None, now);
            return Outcome::Ignored;
        };
        // `MouseHandler.onButton` keeps the time only of a click the screen took.
        self.last_press = Some(now);
        self.dragging = Some(index);
        self.bar_y = None;
        // A pointer press must hit what was drawn, not first reveal an old selection.
        self.focus = Some(index);
        match &mut self.widgets[index] {
            Widget::TextField(field) => {
                let pos = field.position_at(at[0]);
                if double {
                    let (start, end) = field.edit.word_at(pos);
                    field.edit.set_cursor(start, false);
                    field.edit.set_cursor(end, true);
                } else {
                    field.edit.set_cursor(pos, modifiers & SHIFT != 0);
                }
                field.moved(now);
                Outcome::Handled
            }
            _ => self.press_control(host, WidgetId(index), at, modifiers & SHIFT != 0),
        }
    }

    /// A mouse button went up: a drag that began on a widget ends. The first
    /// left release after a slider press returns [`Outcome::Settled`], even if
    /// the pointer left the track or the keyboard focus moved in the meantime.
    pub fn mouse_released(&mut self, button: i32) -> Outcome {
        if button != 0 {
            return Outcome::Ignored;
        }
        self.bar_y = None;
        match self.dragging.take() {
            Some(i) if matches!(self.widgets[i], Widget::Slider(_)) => {
                Outcome::Settled(WidgetId(i))
            }
            Some(_) => Outcome::Handled,
            None => Outcome::Ignored,
        }
    }

    /// Move the selection, thumb or slider captured by the press, including outside
    /// its bounds. A slider answers [`Outcome::Changed`] only if its value moves.
    pub fn mouse_dragged(&mut self, host: &dyn ClientHost, at: [f32; 2], button: i32) -> Outcome {
        let Some(i) = self.dragging.filter(|&i| button == 0 && self.active_at(i)) else {
            return Outcome::Ignored;
        };
        let rect = self.place(i).rect;
        if let Some(last) = self.bar_y.as_mut()
            && let Some(panel) = self.widgets[i].viewport()
        {
            panel.drag(at[1], rect[1], *last);
            *last = at[1];
            return Outcome::Handled;
        }
        let now = host.millis();
        match &mut self.widgets[i] {
            Widget::Slider(slider) => slider.point(WidgetId(i), at[0], rect),
            Widget::TextField(field) => {
                let pos = field.position_at(at[0]);
                field.edit.set_cursor(pos, true);
                field.moved(now);
                Outcome::Handled
            }
            _ => Outcome::Handled,
        }
    }

    /// A key went down (or repeated), named as `screen_key_pressed_pre` names it
    /// (`key.keyboard.tab`). Tab and Shift+Tab move the focus in the order added
    /// (`FocusNavigationEvent.TabNavigation`, wrapping round); Enter or Space presses the
    /// focused button; the focused field edits with Backspace, Delete, the arrows, Home and End
    /// (Ctrl for a word, Shift to select), Ctrl+A to select all, and answers Enter with
    /// [`Outcome::Submitted`]. Native mods also support Ctrl+C/V/X through the system
    /// clipboard. Wasm widgets ignore those clipboard shortcuts. Escape and other keys
    /// are `Ignored`.
    pub fn key_pressed(&mut self, host: &dyn ClientHost, key: &str, modifiers: u32) -> Outcome {
        let now = host.millis();
        let shift = modifiers & SHIFT != 0;
        let ctrl =
            modifiers & CONTROL != 0 || (cfg!(target_os = "macos") && modifiers & SUPER != 0);
        if key == "key.keyboard.tab" {
            return self.tab(!shift, now);
        }
        let Some(index) = self.active_focus() else {
            return Outcome::Ignored;
        };
        let id = WidgetId(index);
        match &mut self.widgets[index] {
            Widget::TextField(field) => {
                let before = field.edit.value.clone();
                let edit_key = match key {
                    "key.keyboard.enter" | "key.keyboard.keypad.enter" => {
                        return Outcome::Submitted(id);
                    }
                    "key.keyboard.backspace" => Some(EditKey::Backspace),
                    "key.keyboard.delete" => Some(EditKey::Delete),
                    "key.keyboard.left" => Some(EditKey::Left),
                    "key.keyboard.right" => Some(EditKey::Right),
                    "key.keyboard.home" => Some(EditKey::Home),
                    "key.keyboard.end" => Some(EditKey::End),
                    "key.keyboard.a" if ctrl => Some(EditKey::SelectAll),
                    _ => None,
                };
                let handled = match edit_key {
                    Some(edit_key) => field.edit.key(edit_key, ctrl, shift),
                    #[cfg(not(target_arch = "wasm32"))]
                    None if ctrl => match key {
                        "key.keyboard.c" => {
                            host.set_clipboard_text(&field.edit.selected_text());
                            true
                        }
                        "key.keyboard.x" => {
                            host.set_clipboard_text(&field.edit.selected_text());
                            field.edit.insert_text("");
                            true
                        }
                        "key.keyboard.v" => {
                            if let Some(text) = host.clipboard_text() {
                                field.edit.insert_text(&text);
                            }
                            true
                        }
                        _ => false,
                    },
                    None => false,
                };
                if !handled {
                    return Outcome::Ignored;
                }
                field.moved(now);
                if field.edit.value != before {
                    Outcome::Changed(id)
                } else {
                    Outcome::Handled
                }
            }
            widget => widget.key(host, id, key, shift),
        }
    }

    /// A character was typed (`screen_char_typed_pre`): the focused field takes it
    /// (`EditBox.charTyped`) when it is one a chat line may hold.
    pub fn char_typed(&mut self, host: &dyn ClientHost, c: char) -> Outcome {
        let Some(index) = self.active_focus() else {
            return Outcome::Ignored;
        };
        let Some(Widget::TextField(field)) = self.widgets.get_mut(index) else {
            return Outcome::Ignored;
        };
        if !is_allowed_chat_character(c) {
            return Outcome::Ignored;
        }
        let before = field.edit.value.clone();
        field.edit.insert_text(c.encode_utf8(&mut [0; 4]));
        field.moved(host.millis());
        if field.edit.value != before {
            Outcome::Changed(WidgetId(index))
        } else {
            Outcome::Handled
        }
    }

    /// `FocusNavigationEvent.TabNavigation`: the next (or previous) active widget after the
    /// focused one, wrapping round; from no focus, the first (or the last).
    fn tab(&mut self, forward: bool, now: u64) -> Outcome {
        let count = self.widgets.len();
        if count == 0 {
            return Outcome::Ignored;
        }
        let start = match (self.focus, forward) {
            (Some(i), true) => i + 1,
            (Some(i), false) => i + count - 1,
            (None, true) => 0,
            (None, false) => count - 1,
        };
        let next = (0..count)
            .map(|step| {
                if forward {
                    (start + step) % count
                } else {
                    (start + count - step) % count
                }
            })
            .find(|&i| self.active_at(i));
        match next {
            Some(i) => {
                self.focus_index(Some(i), now);
                Outcome::Handled
            }
            None => Outcome::Ignored,
        }
    }
}

/// `AbstractButton.playDownSound`.
fn click_sound(host: &dyn ClientHost) {
    host.play_local_sound(&SoundPlay::ui("minecraft:ui.button.click"), 0);
}

#[cfg(test)]
#[path = "widgets_tests.rs"]
mod tests;
