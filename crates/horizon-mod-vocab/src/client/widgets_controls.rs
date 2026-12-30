//! Mod-side state for the controls that are not text editors or plain buttons.
use super::*;
use crate::{LabelLayout, WidgetFace};

/// Static text. Use [`LabelLayout`] to choose wrapping, scrolling or ellipsis.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: retained by the mod; draws with widget_label.
pub struct Label {
    /// `[x, y, width, height]` in GUI pixels.
    pub rect: [f32; 4],
    /// The styled text to draw.
    pub text: Text,
    /// How overflow is handled.
    pub layout: LabelLayout,
    /// Base colour in ARGB.
    pub argb: u32,
}

impl Label {
    /// A white label using the requested layout.
    pub fn new(rect: [f32; 4], text: Text, layout: LabelLayout) -> Self {
        Self {
            rect,
            text,
            layout,
            argb: u32::MAX,
        }
    }
}

/// An atlas region, centred in a box without distorting its aspect ratio.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: retained by the mod; draws with sprite.
pub struct Image {
    /// `[x, y, width, height]` in GUI pixels.
    pub rect: [f32; 4],
    /// GUI atlas sprite name.
    pub sprite: String,
    /// Source rectangle in sprite pixels.
    pub src: [f32; 4],
    /// Optional ARGB multiplier.
    pub tint: Option<u32>,
}

impl Image {
    /// A sprite region without a tint.
    pub fn new(rect: [f32; 4], sprite: impl Into<String>, src: [f32; 4]) -> Self {
        Self {
            rect,
            sprite: sprite.into(),
            src,
            tint: None,
        }
    }
}

/// Draw a GUI sprite region as large as fits, centred in `rect`. `src` and `rect` are
/// `[x, y, width, height]`. Like `DrawContext::sprite`, returns false on missing art.
pub fn inscribed_sprite(
    draw: &mut dyn DrawContext,
    sprite: &str,
    src: [f32; 4],
    rect: [f32; 4],
    tint: Option<u32>,
) -> bool {
    if !valid_rect(src) || !valid_rect(rect) {
        return false;
    }
    let [x, y, w, h] = rect;
    let scale = (w / src[2]).min(h / src[3]);
    let (sw, sh) = (src[2] * scale, src[3] * scale);
    let dst = [x + (w - sw) / 2.0, y + (h - sh) / 2.0, sw, sh];
    valid_rect(dst) && draw.sprite(sprite, src, dst, tint)
}

/// An image button. Its accessible label is not painted over the image.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: retained by the mod; only the face and image draw calls cross.
pub struct Icon {
    /// Image and bounds of the button.
    pub image: Image,
    /// The control’s label, also used for narration.
    pub label: Text,
    /// Whether the control accepts input.
    pub active: bool,
}

impl Icon {
    /// An active icon with a name for narration.
    pub fn new(image: Image, label: Text) -> Self {
        Self {
            image,
            label,
            active: true,
        }
    }
}

/// A check box. A change answers `Outcome::Changed` with its id.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: retained input state; only WidgetFace crosses.
pub struct Checkbox {
    /// `[x, y, width, height]` in GUI pixels.
    pub rect: [f32; 4],
    /// The control’s label, also used for narration.
    pub label: Text,
    /// Current check state.
    pub checked: bool,
    /// Whether the control accepts input.
    pub active: bool,
}

impl Checkbox {
    /// Create a check box with the given initial state.
    pub fn new(rect: [f32; 4], label: Text, checked: bool) -> Self {
        Self {
            rect,
            label,
            checked,
            active: true,
        }
    }
}

/// A choice of labels. Shift-click or wheel up goes backwards.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: the choice list stays in the mod; only current and next labels cross.
pub struct CycleButton {
    /// `[x, y, width, height]` in GUI pixels.
    pub rect: [f32; 4],
    /// Whether the control accepts input.
    pub active: bool,
    choices: Vec<Text>,
    index: usize,
}

impl CycleButton {
    /// `None` when there is no such initial choice (including an empty collection).
    pub fn new(rect: [f32; 4], choices: Vec<Text>, index: usize) -> Option<Self> {
        (index < choices.len()).then_some(Self {
            rect,
            choices,
            index,
            active: true,
        })
    }

    /// The current choice, zero based.
    pub fn index(&self) -> usize {
        self.index
    }

    /// Set a valid choice, returning false for an out-of-range index.
    pub fn set_index(&mut self, index: usize) -> bool {
        if index >= self.choices.len() {
            return false;
        }
        self.index = index;
        true
    }

    /// `AbstractCycleButton.cycleValue`.
    fn cycle(&mut self, id: WidgetId, reverse: bool) -> Outcome {
        let count = self.choices.len();
        let step = if reverse { count - 1 } else { 1 };
        self.index = (self.index + step) % count;
        change(id, count > 1)
    }
}

/// A vanilla 20-pixel high slider. Change its label to reflect `value()` on `Changed`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: retained input state; only WidgetFace crosses.
pub struct Slider {
    /// `[x, y, width]` in GUI pixels.
    pub track: [f32; 3],
    /// The control’s label, also used for narration.
    pub label: Text,
    /// Whether the control accepts input.
    pub active: bool,
    value: f32,
    editing: bool,
}

impl Slider {
    /// Create a slider with its initial value clamped to the unit interval.
    pub fn new(track: [f32; 3], label: Text, value: f32) -> Self {
        let mut slider = Self {
            track,
            label,
            active: true,
            value: 0.0,
            editing: true,
        };
        slider.set_value(value);
        slider
    }

    /// The normalised value, from zero to one.
    pub fn value(&self) -> f32 {
        self.value
    }

    /// `AbstractSliderButton.setValue`: clamp a finite input; report only actual changes.
    pub fn set_value(&mut self, value: f32) -> bool {
        if !value.is_finite() {
            return false;
        }
        let before = self.value;
        self.value = value.clamp(0.0, 1.0);
        self.value != before
    }

    /// `AbstractSliderButton.setValueFromMouse`.
    pub(super) fn point(&mut self, id: WidgetId, x: f32, rect: [f32; 4]) -> Outcome {
        change(id, self.set_value((x - rect[0] - 4.0) / (rect[2] - 8.0)))
    }
}

/// A scrolling, clipped viewport. Attach controls with `Widgets::in_panel`; children use
/// content-local coordinates, but keep their ordinary ids and input outcomes.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: retained viewport; only WidgetFace and the clip cross.
pub struct ScrollPanel {
    /// `[x, y, width, height]` in GUI pixels.
    pub rect: [f32; 4],
    /// The control’s label, also used for narration.
    pub label: Text,
    /// Total height of the content, including the part outside the viewport.
    pub content_height: f32,
    /// Whether the control accepts input.
    pub active: bool,
    amount: f32,
}

impl ScrollPanel {
    /// A viewport scrolled to its top.
    pub fn new(rect: [f32; 4], label: Text, content_height: f32) -> Self {
        Self {
            rect,
            label,
            content_height,
            active: true,
            amount: 0.0,
        }
    }

    /// Greatest legal vertical offset, in pixels.
    pub fn max_scroll(&self) -> f32 {
        if self.content_height.is_finite() {
            (self.content_height - self.rect[3]).max(0.0)
        } else {
            0.0
        }
    }

    /// Current vertical scroll offset, in GUI pixels.
    pub fn scroll(&self) -> f32 {
        self.amount.min(self.max_scroll())
    }

    /// Set the vertical offset, clamped to the scroll range.
    pub fn set_scroll(&mut self, amount: f32) {
        if amount.is_finite() {
            self.amount = amount.clamp(0.0, self.max_scroll());
        }
    }

    fn width(&self) -> f32 {
        self.rect[2] - if self.max_scroll() > 0.0 { 6.0 } else { 0.0 }
    }

    fn reveal(&mut self, top: f32, height: f32) {
        self.set_scroll(self.scroll().max(top + height - self.rect[3]).min(top));
    }

    /// `AbstractScrollArea.mouseDragged`, scaled by the thumb drawn by `ui::scrollbar_sprites`.
    pub(super) fn drag(&mut self, y: f32, top: f32, last: f32) {
        let h = self.rect[3];
        let bar = (h * h / self.content_height).trunc().max(32.0).min(h - 8.0);
        let max = self.max_scroll();
        self.set_scroll(if y < top {
            0.0
        } else if y > top + h {
            max
        } else {
            self.scroll() + (y - last) * (max.max(1.0) / (h - bar)).max(1.0)
        });
    }

    fn key(&mut self, key: &str) -> Outcome {
        let step = match key {
            "key.keyboard.up" => -10.0,
            "key.keyboard.down" => 10.0,
            "key.keyboard.page.up" => -self.rect[3],
            "key.keyboard.page.down" => self.rect[3],
            "key.keyboard.home" => -self.max_scroll(),
            "key.keyboard.end" => self.max_scroll(),
            _ => return Outcome::Ignored,
        };
        self.set_scroll(self.scroll() + step);
        Outcome::Handled
    }
}

/// Single selection, one Tab stop; arrow keys reveal the selected row.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: retained by the mod; only visible rows cross.
pub struct SelectionList {
    viewport: ScrollPanel,
    rows: Vec<Text>,
    row_height: f32,
    selected: Option<usize>,
}

impl SelectionList {
    /// A list with no selection. Row height is in GUI pixels.
    pub fn new(rect: [f32; 4], rows: Vec<Text>, row_height: f32) -> Self {
        let height = row_height * rows.len() as f32;
        Self {
            viewport: ScrollPanel::new(rect, Text::literal(""), height),
            rows,
            row_height,
            selected: None,
        }
    }

    /// Index of the selected row, if any.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Current vertical scroll offset, in GUI pixels.
    pub fn scroll(&self) -> f32 {
        self.viewport.scroll()
    }

    /// Enable or disable input on all rows.
    pub fn set_active(&mut self, active: bool) {
        self.viewport.active = active;
    }

    /// Move or resize the viewport and clamp its scroll offset.
    pub fn set_rect(&mut self, rect: [f32; 4]) {
        self.viewport.rect = rect;
        self.viewport.set_scroll(self.viewport.scroll());
    }

    /// Select and scroll into view. An out-of-range index changes nothing.
    pub fn select(&mut self, selected: Option<usize>) -> bool {
        if let Some(i) = selected {
            if i >= self.rows.len() {
                return false;
            }
            self.viewport
                .reveal(i as f32 * self.row_height, self.row_height);
        }
        self.selected = selected;
        true
    }

    fn choose(&mut self, id: WidgetId, row: usize) -> Outcome {
        let changed = self.selected != Some(row);
        change(id, self.select(Some(row)) && changed)
    }

    fn key(&mut self, id: WidgetId, key: &str) -> Outcome {
        let last = self.rows.len() - 1;
        let page = (self.viewport.rect[3] / self.row_height).floor().max(1.0) as usize;
        let next = match key {
            "key.keyboard.up" => self.selected.map_or(last, |i| i.saturating_sub(1)),
            "key.keyboard.down" => self.selected.map_or(0, |i| (i + 1).min(last)),
            "key.keyboard.home" => 0,
            "key.keyboard.end" => last,
            "key.keyboard.page.up" => self.selected.map_or(last, |i| i.saturating_sub(page)),
            "key.keyboard.page.down" => self
                .selected
                .map_or(0, |i| i.saturating_add(page).min(last)),
            _ if selection(key) && self.selected.is_some() => return Outcome::Submitted(id),
            _ if selection(key) => 0,
            _ => return Outcome::Ignored,
        };
        self.choose(id, next)
    }
}

fn selection(key: &str) -> bool {
    matches!(
        key,
        "key.keyboard.enter" | "key.keyboard.keypad.enter" | "key.keyboard.space"
    )
}

fn change(id: WidgetId, changed: bool) -> Outcome {
    if changed {
        Outcome::Changed(id)
    } else {
        Outcome::Handled
    }
}

pub(super) fn valid_rect([x, y, w, h]: [f32; 4]) -> bool {
    w > 0.0 && h > 0.0 && [x, y, x + w, y + h].iter().all(|v| v.is_finite())
}

impl Widget {
    pub(super) fn viewport(&mut self) -> Option<&mut ScrollPanel> {
        match self {
            Self::SelectionList(list) => Some(&mut list.viewport),
            Self::ScrollPanel(panel) => Some(panel),
            _ => None,
        }
    }

    pub(super) fn rect(&self) -> [f32; 4] {
        match self {
            Self::Button(button) => button.rect,
            Self::TextField(field) => field.rect,
            Self::Label(label) => label.rect,
            Self::Image(image) => image.rect,
            Self::Icon(icon) => icon.image.rect,
            Self::Checkbox(check) => check.rect,
            Self::CycleButton(cycle) => cycle.rect,
            Self::Slider(slider) => {
                let [x, y, w] = slider.track;
                [x, y, w, 20.0]
            }
            Self::SelectionList(list) => list.viewport.rect,
            Self::ScrollPanel(panel) => panel.rect,
        }
    }

    pub(super) fn enabled(&self) -> bool {
        let rect = self.rect();
        valid_rect(rect)
            && match self {
                Self::Button(button) => button.active,
                Self::TextField(field) => field.active,
                Self::Label(_) | Self::Image(_) => false,
                Self::Icon(icon) => icon.active,
                Self::Checkbox(check) => check.active,
                Self::CycleButton(cycle) => cycle.active,
                Self::Slider(slider) => slider.active && rect[2] > 8.0,
                Self::SelectionList(list) => {
                    list.viewport.active
                        && !list.rows.is_empty()
                        && list.row_height >= 1.0
                        && list.viewport.content_height.is_finite()
                        && rect[2] > 6.0
                        && rect[3] > 8.0
                }
                Self::ScrollPanel(panel) => panel.active && rect[2] > 6.0 && rect[3] > 8.0,
            }
    }

    pub(super) fn take_focus(&mut self, now: u64) {
        match self {
            Self::TextField(field) => field.moved_at = now,
            Self::Slider(slider) => slider.editing = true,
            Self::SelectionList(list) => {
                list.select(list.selected);
            }
            _ => {}
        }
    }

    pub(super) fn key(
        &mut self,
        host: &dyn ClientHost,
        id: WidgetId,
        key: &str,
        shift: bool,
    ) -> Outcome {
        match self {
            Self::Button(_) | Self::Icon(_) if selection(key) => {
                click_sound(host);
                Outcome::Pressed(id)
            }
            Self::Checkbox(check) if selection(key) => {
                click_sound(host);
                check.checked = !check.checked;
                Outcome::Changed(id)
            }
            Self::CycleButton(cycle) if selection(key) => {
                click_sound(host);
                cycle.cycle(id, shift)
            }
            Self::Slider(slider) if selection(key) => {
                slider.editing = !slider.editing;
                Outcome::Handled
            }
            Self::Slider(slider) if slider.editing => {
                let step = match key {
                    "key.keyboard.left" => -1.0,
                    "key.keyboard.right" => 1.0,
                    _ => return Outcome::Ignored,
                };
                change(
                    id,
                    slider.set_value(slider.value + step / (slider.track[2] - 8.0)),
                )
            }
            Self::SelectionList(list) => list.key(id, key),
            Self::ScrollPanel(panel) => panel.key(key),
            _ => Outcome::Ignored,
        }
    }

    pub(super) fn wheel(&mut self, id: WidgetId, delta: f32) -> Outcome {
        let rate = match self {
            Self::CycleButton(cycle) => return cycle.cycle(id, delta > 0.0),
            Self::SelectionList(list) => list.row_height / 2.0,
            _ => 10.0,
        };
        let Some(panel) = self.viewport().filter(|p| p.max_scroll() > 0.0) else {
            return Outcome::Ignored;
        };
        let previous = panel.scroll();
        panel.set_scroll(previous - delta * rate);
        if panel.scroll() == previous {
            Outcome::Ignored
        } else {
            Outcome::Handled
        }
    }
}

/// Absolute layout shared by paint, hit testing, drag capture and scroll routing.
#[derive(Clone, Copy)]
pub(super) struct Place {
    pub rect: [f32; 4],
    pub clip: Option<[f32; 4]>,
}

impl Place {
    pub(super) fn visible_bounds(self) -> Option<[f32; 4]> {
        if !valid_rect(self.rect) {
            return None;
        }
        let Some([left, top, width, height]) = self.clip else {
            return Some(self.rect);
        };
        let [x, y, w, h] = self.rect;
        let (x0, y0) = (x.max(left), y.max(top));
        let (x1, y1) = ((x + w).min(left + width), (y + h).min(top + height));
        (x0 < x1 && y0 < y1).then_some([x0, y0, x1 - x0, y1 - y0])
    }

    pub(super) fn contains(self, at: [f32; 2]) -> bool {
        over(self.rect, at) && self.clip.is_none_or(|clip| over(clip, at))
    }
}

impl Widgets {
    /// Make a later widget a child of a panel, using the child's rectangle in the panel's
    /// content coordinates. A panel cannot itself be a child. Returns false on invalid ids.
    pub fn in_panel(&mut self, panel: WidgetId, child: WidgetId) -> bool {
        if panel >= child
            || self.scroll_panel(panel).is_none()
            || self.widget(child).is_none()
            || self.scroll_panel(child).is_some()
        {
            return false;
        }
        if child.0 >= self.parents.len() {
            self.parents.resize(child.0 + 1, None);
        }
        self.parents[child.0] = Some(panel.0);
        true
    }

    pub(super) fn parent(&self, index: usize) -> Option<usize> {
        self.parents.get(index).copied().flatten()
    }

    pub(super) fn place(&self, index: usize) -> Place {
        let mut rect = self.widgets[index].rect();
        let clip = self
            .parent(index)
            .and_then(|p| self.scroll_panel(WidgetId(p)))
            .map(|panel| {
                let [x, y, _, h] = panel.rect;
                rect[0] += x;
                rect[1] += y - panel.scroll();
                [x, y, panel.width(), h]
            });
        Place { rect, clip }
    }

    /// The control's GUI rectangle after scrolling and clipping to its panel. Use it to
    /// anchor a tooltip. Hidden controls and ids outside this group return `None`.
    pub fn visible_bounds(&self, id: WidgetId) -> Option<[f32; 4]> {
        self.widget(id)?;
        self.place(id.0).visible_bounds()
    }

    pub(super) fn active_at(&self, index: usize) -> bool {
        self.widgets.get(index).is_some_and(Widget::enabled)
            && self.parent(index).is_none_or(|p| self.widgets[p].enabled())
    }

    pub(super) fn reveal(&mut self, index: usize) {
        let [_, top, _, h] = self.widgets[index].rect();
        if let Some(p) = self.parent(index)
            && let Widget::ScrollPanel(panel) = &mut self.widgets[p]
        {
            panel.reveal(top, h);
        }
    }

    pub(super) fn hit(&self, at: [f32; 2]) -> Option<usize> {
        // Like Screen.mouseClicked, visit controls in registration order. The panel
        // delegates to its children before handling its scrollbar or empty space.
        let accepts = |i| self.active_at(i) && self.place(i).contains(at);
        let first = (0..self.widgets.len()).find(|&i| accepts(i))?;
        if matches!(self.widgets[first], Widget::ScrollPanel(_))
            && let Some(child) = (first + 1..self.widgets.len())
                .find(|&i| self.parent(i) == Some(first) && accepts(i))
        {
            return Some(child);
        }
        Some(first)
    }

    /// Pass `event.screen.mouse` and `event.scroll` from `screen_mouse_scrolled_pre`.
    /// A child that does not take the wheel lets its enclosing panel scroll.
    pub fn mouse_scrolled(&mut self, at: [f32; 2], scroll: [f64; 2]) -> Outcome {
        let delta = scroll[1] as f32;
        if !delta.is_finite() || delta == 0.0 {
            return Outcome::Ignored;
        }
        let Some(i) = self.hit(at) else {
            return Outcome::Ignored;
        };
        let answer = self.widgets[i].wheel(WidgetId(i), delta);
        if !answer.handled()
            && let Some(p) = self.parent(i)
        {
            return self.widgets[p].wheel(WidgetId(p), delta);
        }
        answer
    }

    pub(super) fn press_control(
        &mut self,
        host: &dyn ClientHost,
        id: WidgetId,
        at: [f32; 2],
        shift: bool,
    ) -> Outcome {
        let rect = self.place(id.0).rect;
        let widget = &mut self.widgets[id.0];
        if let Some(panel) = widget.viewport()
            && panel.max_scroll() > 0.0
            && at[0] >= rect[0] + rect[2] - 6.0
        {
            self.bar_y = Some(at[1]);
            return Outcome::Handled;
        }
        match widget {
            Widget::SelectionList(list) => {
                let row = ((at[1] - rect[1] + list.scroll()) / list.row_height).floor() as usize;
                list.choose(id, row)
            }
            Widget::ScrollPanel(_) => Outcome::Handled,
            Widget::Slider(slider) => {
                slider.editing = true;
                slider.point(id, at[0], rect)
            }
            _ => widget.key(host, id, "key.keyboard.enter", shift),
        }
    }
}

impl SelectionList {
    fn draw(&self, draw: &mut dyn DrawContext, paint: Paint) -> Result<(), crate::TextFormError> {
        let [x, y, _, h] = paint.rect;
        let amount = self.scroll();
        let width = self.viewport.width();
        let count = self.rows.len();
        let first = (amount / self.row_height).floor() as usize;
        let end = (((amount + h) / self.row_height).ceil() as usize).min(count);
        for i in first..end {
            let selected = self.selected == Some(i);
            let rect = [
                x,
                y + i as f32 * self.row_height - amount,
                width,
                self.row_height,
            ];
            draw.widget_control(
                rect,
                &self.rows[i],
                None,
                WidgetFace::Row {
                    index: i,
                    count,
                    selected,
                },
                WidgetState {
                    hovered: paint.state.hovered && over(rect, paint.mouse),
                    focused: paint.state.focused
                        && (selected || (self.selected.is_none() && i == first)),
                    ..paint.state
                },
            )?;
        }
        draw.widget_control(
            paint.rect,
            &self.viewport.label,
            None,
            WidgetFace::Scrollbar {
                amount,
                max: self.viewport.max_scroll(),
            },
            paint.state,
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct Paint {
    pub rect: [f32; 4],
    pub state: WidgetState,
    pub mouse: [f32; 2],
    pub dragging: bool,
}

impl Widget {
    pub(super) fn paint(
        &mut self,
        draw: &mut dyn DrawContext,
        paint: Paint,
        now: u64,
    ) -> Result<(), crate::TextFormError> {
        let Paint {
            rect,
            state,
            dragging,
            ..
        } = paint;
        let mut control = |label: &Text, next: Option<&Text>, face: WidgetFace| {
            draw.widget_control(rect, label, next, face, state)
        };
        match self {
            Self::Button(button) => {
                draw.widget_button_with_state(rect, &button.label, button.sprites.as_ref(), state)?;
            }
            Self::TextField(field) => {
                let mut view = field.view(state.focused, now);
                view.rect = rect;
                if !state.active {
                    view.text_color = TEXT_COLOR_INACTIVE;
                }
                let layout = draw.widget_text_field_with_state(&view, state);
                field.scroll = layout.scroll;
                field.edges = layout.edges;
            }
            Self::Label(label) => draw.widget_label(rect, &label.text, label.layout, label.argb)?,
            Self::Image(image) => {
                inscribed_sprite(draw, &image.sprite, image.src, rect, image.tint);
            }
            Self::Icon(icon) => {
                control(&icon.label, None, WidgetFace::Icon)?;
                let [x, y, w, h] = rect;
                let inner = [x + 2.0, y + 2.0, w - 4.0, h - 4.0];
                inscribed_sprite(
                    draw,
                    &icon.image.sprite,
                    icon.image.src,
                    inner,
                    icon.image.tint,
                );
            }
            Self::Checkbox(check) => control(
                &check.label,
                None,
                WidgetFace::Checkbox {
                    checked: check.checked,
                },
            )?,
            Self::CycleButton(cycle) => {
                let count = cycle.choices.len();
                let index = cycle.index;
                control(
                    &cycle.choices[index],
                    Some(&cycle.choices[(index + 1) % count]),
                    WidgetFace::Cycle { index, count },
                )?;
            }
            Self::Slider(slider) if rect[2] > 8.0 => {
                control(
                    &slider.label,
                    None,
                    WidgetFace::Slider {
                        value: slider.value,
                        editing: slider.editing,
                        dragging,
                    },
                )?;
            }
            Self::Slider(_) => {}
            Self::SelectionList(list) => {
                if list.row_height >= 1.0
                    && rect[2] > 6.0
                    && rect[3] > 8.0
                    && draw.push_clip(rect).is_ok()
                {
                    let result = list.draw(draw, paint);
                    let _ = draw.pop_clip();
                    result?;
                }
            }
            Self::ScrollPanel(panel) => {
                control(
                    &panel.label,
                    None,
                    WidgetFace::Panel {
                        amount: panel.scroll(),
                        max: panel.max_scroll(),
                    },
                )?;
            }
        }
        Ok(())
    }
}
