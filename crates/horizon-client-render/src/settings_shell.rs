//! What Horizon's searchable settings screens share: the frame's geometry, its list of pages,
//! groups and rows, and how the keyboard moves through them. Which settings a screen has, and what
//! they do, stay in that screen; the look comes from `graphics_style`.
//!
//! A new screen implements [`Screen`], describing its rows from the settings, and [`Shell`] does
//! everything else: drawing, clicks, one scroll path, a controller's focus and its declared
//! buttons, keys and each row's description (`extras_ui` is the smallest; `graphics_ui` has
//! pages, sliders, costs and Undo; `controller_ui` has bindings, [`Value::Binding`], whose wait
//! for a button or a key the shell runs; `shader_ui` has pages read from a shader pack, rows that
//! link to pages out of the page list, and Apply). A page list with more pages than the column
//! has room for collapses into one `‹ Name ›` row (`hud_kit::tabs`), leaving none out.
use crate::{
    graphics_style as style,
    hud::{HudAtlas, HudBatch},
    hud_kit::tabs,
    lang,
    pad_glyph::{self, Glyph},
    settings::Settings,
    text::Text,
    ui,
};
use std::{borrow::Cow, sync::Arc};

/// The screen's parts in GUI pixels. Down the left: the mark, the search
/// field, the page list, and Undo and Done at the foot. On the right: the
/// plate with the open page's name and its list, and the strip under it that
/// describes the hovered setting. `list_x`, `list_w`, `top` and `bottom` are
/// the list's view.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Columns {
    pub(crate) side_x: f32,
    pub(crate) side_y: f32,
    pub(crate) plate: [f32; 4],
    pub(crate) dock: [f32; 4],
    pub(crate) list_x: f32,
    pub(crate) list_w: f32,
    pub(crate) top: f32,
    pub(crate) bottom: f32,
    /// The lines the strip has for a description (`with_note_lines`).
    note_lines: usize,
}
/// Between rows side by side on one line.
const SLOT_GAP: f32 = 4.0;
/// The lines of description a strip has unless its screen asks for more.
const NOTE_LINES: usize = 2;
/// The height of a line of description.
const NOTE_LINE_H: f32 = 10.0;
/// The strip's text from its left edge, and its first line (the name) from its top.
const DOCK_INSET: f32 = 12.0;
const DOCK_NAME_Y: f32 = 8.0;
/// A cost's square before the name: its side, how far down it sits, and the name after it.
const COST_SQUARE: f32 = 4.0;
const COST_SQUARE_Y: f32 = 10.0;
const COST_NAME_X: f32 = 8.0;
/// What the strip keeps clear at its right of a name with its cost.
const COST_LINE_SLACK: f32 = 32.0;
/// A taller strip leaves the list at least this high.
const MIN_LIST_H: f32 = 60.0;
/// From one place in the page list to the next.
const PAGE_STEP: f32 = 18.0;
/// Between the foot's buttons, over and beside one another, and over them.
const FOOT_GAP: f32 = 4.0;
impl Columns {
    pub(crate) fn of(w: f32, h: f32) -> Self {
        let side_w = style::CONTROL_W;
        let gap = if w >= 560.0 { 16.0 } else { 8.0 };
        let pw = (w - 16.0 - side_w - gap).min(432.0).floor();
        let side_x = ((w - side_w - gap - pw) / 2.0).floor();
        let px = side_x + side_w + gap;
        // A short screen (a 720p window at scale 3) gives the margin to the list.
        let side_y = if h >= style::TITLED { 24.0 } else { 8.0 };
        let dock = [px, h - 8.0 - style::DOCK_H, pw, style::DOCK_H];
        let plate = [px, side_y, pw, dock[1] - 4.0 - side_y];
        let list_x = px + 8.0;
        Self {
            side_x,
            side_y,
            plate,
            dock,
            list_x,
            list_w: pw - 16.0 - style::SCROLLER_W - 2.0,
            top: side_y + 30.0,
            bottom: plate[1] + plate[3] - 6.0,
            note_lines: NOTE_LINES,
        }
    }
    /// The strip grown up over the plate for `wanted` lines of description, as far as the list
    /// keeps its height.
    pub(crate) fn with_note_lines(mut self, wanted: usize) -> Self {
        let spare = ((self.bottom - self.top - MIN_LIST_H) / NOTE_LINE_H).max(0.0) as usize;
        let grown = wanted.saturating_sub(NOTE_LINES).min(spare);
        let extra = grown as f32 * NOTE_LINE_H;
        self.dock[1] -= extra;
        self.dock[3] += extra;
        self.plate[3] -= extra;
        self.bottom -= extra;
        self.note_lines = NOTE_LINES + grown;
        self
    }
    /// The search field, under the mark.
    pub(crate) fn search(&self) -> [f32; 4] {
        [
            self.side_x,
            self.side_y + 26.0,
            style::CONTROL_W,
            style::SEARCH_H,
        ]
    }
    /// The search field's clear button, at its right end.
    pub(crate) fn clear(&self) -> [f32; 4] {
        let [x, y, w, h] = self.search();
        [x + w - h, y, h, h]
    }
    /// Room for vanilla's scroller, whose thumb is 32 high and 8 short of its track.
    pub(crate) fn scrolls(&self) -> bool {
        self.bottom - self.top >= 40.0
    }
    pub(crate) fn bar_x(&self) -> f32 {
        self.plate[0] + self.plate[2] - 8.0 - style::SCROLLER_W
    }
    /// The `i`th place in the page list, under the search field: a page, or a line naming the
    /// pages under it.
    pub(crate) fn page(&self, i: usize) -> [f32; 4] {
        [
            self.side_x,
            self.side_y + 56.0 + i as f32 * PAGE_STEP,
            style::CONTROL_W,
            16.0,
        ]
    }
    /// How many places the page list has room for, from its first down to above Done,
    /// or above Undo where the foot has it (`over`).
    pub(crate) fn page_room(&self, over: bool) -> usize {
        let room = self.button(usize::from(over))[1] - FOOT_GAP - self.page(0)[1];
        (room / PAGE_STEP).floor().max(0.0) as usize
    }
    /// Done (`0`), and Undo over it (`1`): under the page list, level with the strip.
    pub(crate) fn button(&self, i: usize) -> [f32; 4] {
        let foot = self.dock[1] + self.dock[3] - style::BUTTON_H;
        let y = if i == 0 {
            foot
        } else {
            foot - FOOT_GAP - style::BUTTON_H
        };
        [self.side_x, y, style::CONTROL_W, style::BUTTON_H]
    }
    /// A row's control column: its button, tick box or slider.
    pub(crate) fn track(&self) -> (f32, f32) {
        let x = self.list_x + self.list_w - style::INSET - style::CONTROL_W;
        (x, style::CONTROL_W)
    }
    /// A slider's track: the control column on vanilla's surfaces, else short of its value, which
    /// has the rest of the row's end.
    pub(crate) fn slider(&self) -> (f32, f32) {
        if style::vanilla_surfaces() {
            return self.track();
        }
        let width = (self.list_w * 0.2).floor().clamp(48.0, 84.0);
        let (x, w) = self.track();
        let value = style::SLIDER_VALUE_W + style::SLIDER_VALUE_GAP;
        (x + w - value - width, width)
    }
    /// A slider's value for the pointer at `x`: the handle's middle follows it.
    pub(crate) fn slider_at(&self, x: f32) -> f32 {
        let (tx, tw) = self.slider();
        ((x - tx - style::SLIDER_END) / (tw - 2.0 * style::SLIDER_END)).clamp(0.0, 1.0)
    }
    /// A press at `x` is on a slider's track, not on the row's name or the value beside it.
    fn on_slider(&self, x: f32) -> bool {
        let (tx, tw) = self.slider();
        let end = if style::vanilla_surfaces() {
            style::INSET
        } else {
            2.0
        };
        x >= tx && x < tx + tw + end
    }
    /// A row's whole width at `y`.
    pub(crate) fn row(&self, y: f32) -> [f32; 4] {
        [self.list_x, y, self.list_w, style::ROW]
    }
    /// The `index`th of `count` rows side by side on the line at `y`.
    pub(crate) fn slot(&self, y: f32, (index, count): (usize, usize)) -> [f32; 4] {
        let count = count.max(1) as f32;
        let width = (self.list_w - SLOT_GAP * (count - 1.0)) / count;
        [
            self.list_x + index as f32 * (width + SLOT_GAP),
            y,
            width,
            style::ROW,
        ]
    }
}

/// A line of the list at `y` in its content: a page's name (only while
/// searching, which shows every page), a group's name with the height of the
/// panel its rows sit on, or a setting.
#[derive(Clone, Copy)]
pub(crate) struct Line<P, S> {
    pub(crate) y: f32,
    pub(crate) page: P,
    pub(crate) group: Option<(&'static str, f32)>,
    pub(crate) setting: Option<S>,
    /// Shares the line of the row before it.
    pub(crate) beside: bool,
    /// A setting's height (`Row::h`).
    row_h: f32,
}
impl<P, S> Line<P, S> {
    pub(crate) fn h(&self) -> f32 {
        match (&self.setting, self.group) {
            (Some(_), _) => self.row_h,
            (None, Some(_)) => style::GROUP_ROW,
            (None, None) => style::PAGE_ROW,
        }
    }
}

/// The rule between two rows of a group; vanilla's surfaces have none.
fn rule_h() -> f32 {
    if style::vanilla_surfaces() { 0.0 } else { 1.0 }
}

/// Lays lines out from the top.
pub(crate) struct Lines<P, S> {
    lines: Vec<Line<P, S>>,
    y: f32,
}
impl<P: Copy, S: Copy> Lines<P, S> {
    pub(crate) fn new() -> Self {
        Self {
            lines: Vec::new(),
            y: 0.0,
        }
    }
    /// A page's name over its matches, while searching.
    pub(crate) fn page(&mut self, page: P) {
        if !self.lines.is_empty() {
            self.y += style::PAGE_GAP;
        }
        self.lines.push(Line {
            y: self.y,
            page,
            group: None,
            setting: None,
            beside: false,
            row_h: 0.0,
        });
        self.y += style::PAGE_ROW;
    }
    /// A named group of rows, each with its height; `true` puts a row on the line of the one
    /// before it, which is as high.
    pub(crate) fn group(&mut self, page: P, name: &'static str, rows: Vec<(S, bool, f32)>) {
        // A rule has a line of its own between two rows, so every row is as high.
        let rule = rule_h();
        let lines = rows.iter().filter(|(_, beside, _)| !beside);
        let panel = lines.map(|(_, _, h)| h + rule).sum::<f32>() - rule;
        self.lines.push(Line {
            y: self.y,
            page,
            group: Some((name, panel)),
            setting: None,
            beside: false,
            row_h: 0.0,
        });
        self.y += style::GROUP_ROW;
        for (i, (setting, beside, h)) in rows.into_iter().enumerate() {
            if beside {
                self.y -= h;
            } else if i > 0 {
                self.y += rule;
            }
            self.lines.push(Line {
                y: self.y,
                page,
                group: None,
                setting: Some(setting),
                beside,
                row_h: h,
            });
            self.y += h;
        }
        self.y += style::GROUP_GAP;
    }
    /// The lines and the content's height.
    pub(crate) fn finish(self) -> (Vec<Line<P, S>>, f32) {
        (self.lines, (self.y - style::GROUP_GAP).max(0.0))
    }
}

/// The world or the menu's background, veiled.
pub(crate) fn backdrop(batch: &mut HudBatch, atlas: &HudAtlas, in_world: bool) {
    let (w, h) = (batch.width, batch.height);
    ui::menu_background(batch, atlas, 0.0, 0.0, w, h, in_world);
    style::veil_over(batch, atlas, [0.0, 0.0, w, h], in_world);
}

/// The mark and the screen's name over the search field.
pub(crate) fn mark(batch: &mut HudBatch, atlas: &HudAtlas, cols: &Columns, title: &str) {
    let (x, y) = (cols.side_x, cols.side_y);
    style::fill(batch, atlas, [x, y + 2.0, 6.0, 6.0], style::accent());
    let horizon = Text::literal("Horizon");
    batch.text_styled(atlas, &horizon, x + 10.0, y, style::WHITE, true);
    let title = Text::literal(title);
    batch.text_styled(atlas, &title, x, y + 10.0, style::muted(), true);
}

fn register_tab(
    name: &str,
    rect: [f32; 4],
    (has, open, focused): (bool, bool, bool),
    cursor: (f32, f32),
) -> bool {
    let [x, y, w, h] = rect;
    crate::widgets::record(name, rect, has);
    let hover = has && ui::hovered(cursor, x, y, w, h);
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::button(name.to_owned(), rect, has)
            .hovered(hover)
            .focused(focused)
    });
    crate::widgets::widget_cursor(hover, has);
    if has {
        crate::widgets::target_as(rect, crate::widgets::Kind::Tab(open));
    }
    hover
}

fn fit_tab<'a>(atlas: &HudAtlas, label: &'a str, room: f32) -> Cow<'a, str> {
    // Keep the localized separator and count intact. The narrator still gets the full title.
    if atlas.font.width(label) <= room {
        return Cow::Borrowed(label);
    }
    let (name, _) = name_and_value(label);
    let suffix = &label[name.len()..];
    let short = style::fit(atlas, &name, room - atlas.font.width(suffix));
    Cow::Owned(format!("{short}{suffix}"))
}

/// A page in the page list: the open page on a plate with the accent's bar beside it, the
/// others bare text. `has`: something to show under it.
pub(crate) fn page_tab(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    name: &str,
    (has, open, focused): (bool, bool, bool),
    cursor: (f32, f32),
    draw_open_bg: bool,
) {
    let [px, py, pw, ph] = rect;
    let hover = register_tab(name, rect, (has, open, focused), cursor);
    if open && draw_open_bg {
        style::open_page(batch, atlas, rect);
    }
    let color = match (open || hover, has) {
        (true, _) => style::WHITE,
        (false, true) => style::soft(),
        (false, false) => style::muted(),
    };
    let ty = py + ((ph - 8.0) / 2.0).floor();
    // Keep a short count on a tab legible before resorting to an ellipsis.
    let room = pw - 12.0;
    let name = fit_tab(atlas, name, room / 0.875);
    let scale = (room / atlas.font.width(&name)).min(1.0);
    batch.text_styled_scaled(
        atlas,
        &Text::literal(name),
        px + 8.0,
        ty,
        color,
        true,
        scale,
    );
    if focused {
        style::ring(batch, atlas, rect, style::WHITE);
    }
}

/// The search field, with its hint or clear button.
pub(crate) fn search_field(
    search: &mut ui::EditBox,
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    cursor: (f32, f32),
    focused: bool,
) {
    let rect = cols.search();
    style::well(batch, atlas, rect);
    search.focused = focused;
    let [x, y, w, h] = rect;
    let clear = cols.clear();
    (search.x, search.y) = (x + 5.0, y + ((h - 8.0) / 2.0).floor());
    search.width = clear[0] - search.x;
    search.text_color = style::WHITE;
    // The whole field, but for the clear button while it shows: a click there must not press it.
    let frame = [
        x,
        y,
        if search.value.is_empty() {
            w
        } else {
            clear[0] - x
        },
        h,
    ];
    search.frame = Some(frame);
    let hovered = search.hovered_at(cursor);
    search.draw_hovered(batch, atlas, None, hovered);
    if search.value.is_empty() && !focused {
        let hint = Text::literal(search.message.clone());
        batch.text_styled(atlas, &hint, x + 5.0, search.y, style::muted(), true);
    }
    if !search.value.is_empty() {
        let hover = ui::hovered(cursor, clear[0], clear[1], clear[2], clear[3]);
        crate::widgets::widget_cursor(hover, true);
        let color = if hover { style::WHITE } else { style::muted() };
        let cy = y + ((h - 8.0) / 2.0).floor();
        ui::centered_text(
            batch,
            atlas,
            &Text::literal("×"),
            clear[0],
            cy,
            clear[2],
            color,
        );
    }
    if focused {
        style::ring(batch, atlas, frame, style::WHITE);
    }
}

/// The open page's name (or the search's) and rule, over its already-painted plate.
pub(crate) fn plate(batch: &mut HudBatch, atlas: &HudAtlas, cols: &Columns, heading: &str) {
    let [px, py, pw, _] = cols.plate;
    let heading = Text::literal(style::fit(atlas, heading, pw - 24.0));
    batch.text_styled(atlas, &heading, px + 12.0, py + 10.0, style::WHITE, true);
    style::heading_rule(batch, atlas, [px + 8.0, py + 24.0, pw - 16.0, 1.0]);
}

/// The list, clipped to its view: each group's panel, then its names and rows on it. `row`
/// draws a setting at its `y`; `page_name` names a page, in the player's language.
pub(crate) fn list<P: Copy, S: Copy>(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    lines: &[Line<P, S>],
    scroll: f32,
    page_name: impl Fn(P) -> String,
    mut row: impl FnMut(&mut HudBatch, S, f32),
) {
    let start = batch.vertices.len();
    let mark = crate::widgets::targets_mark();
    let row_y = |line: &Line<P, S>| cols.top + line.y - scroll;
    let shows = |y: f32, h: f32| y + h > cols.top && y < cols.bottom;
    for line in lines {
        let y = row_y(line);
        if let Some((_, panel)) = line.group
            && shows(y + style::GROUP_ROW, panel)
        {
            let rect = [cols.list_x, y + style::GROUP_ROW, cols.list_w, panel];
            style::group(batch, atlas, rect);
        }
    }
    // A group's first row, which has no rule over it.
    let mut first = false;
    for line in lines {
        let y = row_y(line);
        let after_name = std::mem::replace(&mut first, line.group.is_some());
        if !shows(y, line.h()) {
            continue;
        }
        let Some(setting) = line.setting else {
            let (name, color, dy) = match line.group {
                Some((name, _)) => (lang::get(name), style::muted(), 3.0),
                None => (page_name(line.page), style::accent(), 4.0),
            };
            let name = Text::literal(name);
            batch.text_styled(atlas, &name, cols.list_x + 2.0, y + dy, color, true);
            continue;
        };
        if !after_name && !line.beside {
            let rule = [cols.list_x + 8.0, y - 1.0, cols.list_w - 16.0, 1.0];
            style::rule(batch, atlas, rule);
        }
        row(batch, setting, y);
    }
    if lines.is_empty() {
        let none = Text::literal(lang::get("No settings match."));
        batch.text_styled(
            atlas,
            &none,
            cols.list_x + 2.0,
            cols.top + 4.0,
            style::muted(),
            true,
        );
    }
    batch.clip_since(
        start,
        cols.list_x,
        cols.top,
        cols.list_x + cols.list_w,
        cols.bottom,
    );
    crate::widgets::clip_targets(mark, cols.top, cols.bottom);
}

/// A control's label as its name and its value ("Render Distance" and "12 chunks").
pub(crate) fn name_and_value(label: &str) -> (String, Option<String>) {
    // `options.generic_value` ("%s: %s") joins vanilla's; Horizon's use ": " too.
    let format = lang::get("options.generic_value");
    let sep = format
        .split("%s")
        .nth(1)
        .filter(|sep| !sep.is_empty() && label.contains(*sep))
        .unwrap_or(": ");
    match label.split_once(sep) {
        Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
        None => (label.to_owned(), None),
    }
}

/// A slider's position one step on: a step of its own, or a pixel of its `width` wide track.
pub(crate) fn slider_step(pos: f32, steps: Option<u32>, width: f32, forward: bool) -> f32 {
    if let Some(steps) = steps {
        let steps = steps as f32;
        let current = (pos * steps).round();
        let next = if forward {
            current + 1.0
        } else {
            current - 1.0
        };
        (next / steps).clamp(0.0, 1.0)
    } else {
        let delta = 1.0 / (width - 8.0).max(1.0);
        if forward {
            (pos + delta).min(1.0)
        } else {
            (pos - delta).max(0.0)
        }
    }
}

/// A setting's row as the screen reads it.
pub(crate) struct RowView<'a> {
    pub(crate) agent_id: Option<&'static str>,
    /// The whole caption ("Render Distance: 12 chunks"), for the narrator.
    pub(crate) label: &'a str,
    pub(crate) name: &'a str,
    pub(crate) value: Option<&'a str>,
    pub(crate) switch: Option<bool>,
    pub(crate) slider: Option<f32>,
    /// Can be used now.
    pub(crate) live: bool,
    pub(crate) inactive: bool,
    pub(crate) hover: bool,
    pub(crate) focused: bool,
    /// Its slider is being dragged.
    pub(crate) held: bool,
    /// A key binding, drawn as a button rather than a value between arrows: whether it waits for
    /// its key.
    pub(crate) key: Option<bool>,
    /// A short note beside the control, in the warning colour.
    pub(crate) tag: Option<&'a str>,
    /// Where the row takes a controller's focus and a scripted press: short of the parts of it
    /// that are pressed by themselves. The focus is outlined round the whole row.
    pub(crate) target: [f32; 4],
    /// Its choices, all shown, and where each is (`segment_rects`).
    pub(crate) segments: Option<(&'a Segments, &'a [[f32; 4]])>,
    /// The pointer, over the list.
    pub(crate) pointer: Option<(f32, f32)>,
    /// How far in its name starts, for a setting of the row above.
    pub(crate) indent: f32,
    /// The colours its slider goes through.
    pub(crate) ramp: Option<&'a [u32]>,
    /// A colour's sample, and whether its picker is open.
    pub(crate) sample: Option<(style::Swatch, bool)>,
}

/// A setting's row at `y`, its name on the left and its control on the right.
pub(crate) fn row(batch: &mut HudBatch, atlas: &HudAtlas, cols: &Columns, y: f32, view: &RowView) {
    let &RowView {
        agent_id,
        label,
        name,
        value,
        switch,
        slider,
        live,
        inactive,
        hover,
        focused,
        held,
        key,
        tag,
        target,
        segments,
        pointer,
        indent,
        ramp,
        sample,
    } = view;
    let rect = cols.row(y);
    let (tx, tw) = cols.track();
    let (sx, sw) = cols.slider();
    let right = tx + tw;
    let control = [
        tx,
        y + (style::ROW - style::CONTROL_H) / 2.0,
        tw,
        style::CONTROL_H,
    ];
    let active = live && (hover || focused || held);
    if active {
        self::lit(batch, atlas, rect);
    }
    // AbstractSliderButton.handleCursor: a dragged slider resizes, buttons point.
    if slider.is_some() {
        crate::widgets::slider_cursor(hover, live, held);
    } else {
        crate::widgets::widget_cursor(hover, live);
    }
    // The control socket's widget tree, the narrator and a controller's focus.
    let kind = match slider {
        Some(value) => crate::widgets::Kind::Slider {
            value,
            track: [sx + style::SLIDER_END, sw - 2.0 * style::SLIDER_END],
        },
        None => crate::widgets::Kind::Button,
    };
    crate::widgets::record_with_id(agent_id, label, target, live, kind);
    crate::widgets::narratable(|| {
        match (switch, slider) {
            (Some(on), _) => {
                crate::widgets::Narratable::checkbox(name.to_owned(), on, target, live)
            }
            (_, Some(_)) => crate::widgets::Narratable::slider(label.to_owned(), target, live),
            _ => crate::widgets::Narratable::button(label.to_owned(), target, live),
        }
        .hovered(hover)
        .focused(focused)
    });
    if live {
        crate::widgets::target_as(target, kind);
        if target != rect {
            crate::widgets::outlined_by(target, rect);
        }
    }
    let color = if live && !inactive {
        style::WHITE
    } else {
        style::muted()
    };
    let ty = y + ((style::ROW - 8.0) / 2.0).floor();
    let lit = live && (hover || held);
    let left = rect[0] + style::INSET + indent;
    // An action (Calibrate...) is a button across the row, as vanilla's lists have them.
    if switch.is_none() && slider.is_none() && value.is_none() {
        let wide = [left, control[1], right - left, style::CONTROL_H];
        style::button(batch, atlas, wide, &Text::literal(name), (lit, live, false));
    } else {
        let value = value.unwrap_or_default();
        // A warning tag takes its room from the name, before the control.
        // Where the control starts, and the value's text for a slider at rest.
        let start = match (switch, slider) {
            (Some(_), _) => right - style::CONTROL_H,
            (None, Some(_)) => sx,
            (None, None) => match segments {
                Some((_, rects)) => rects.first().map_or(right, |r| r[0]),
                None if sample.is_some() => code_rect(cols, y)[0],
                None => right - style::value_w(atlas, value),
            },
        };
        let tag = tag
            .filter(|_| live)
            .map(|t| style::fit(atlas, t, (start - left - 12.0) / 2.0));
        let tag = tag.as_deref();
        let tag_w = tag.map_or(0.0, |tag| atlas.font.width(tag) + 6.0);
        match (switch, slider) {
            (Some(on), _) => style::checkbox(batch, atlas, right, y, on, (lit, live)),
            (None, Some(position)) => {
                let value = Text::literal(value);
                let whole = [sx, control[1], right - sx, style::CONTROL_H];
                match ramp {
                    Some(ramp) => {
                        style::ramp_slider(batch, atlas, whole, &value, position, ramp, lit)
                    }
                    None => style::slider(batch, atlas, whole, &value, position, (lit, live)),
                }
            }
            (None, None) if let Some((sample, open)) = sample => {
                let rect = style::colour_sample(right, y);
                style::swatch(batch, atlas, rect, sample, (open, lit));
            }
            (None, None) if let Some((segments, rects)) = segments => {
                segments.draw(batch, atlas, rects, value, (live, pointer));
            }
            (None, None) if key.is_some() => {
                let value = Text::literal(value);
                let value = match key {
                    Some(true) => value.with_color(crate::text::YELLOW),
                    _ => value,
                };
                let chip = style::value_rect(start, right, y);
                style::button(batch, atlas, chip, &value, (lit, live, false));
            }
            (None, None) => {
                let value = Text::literal(value);
                style::cycler(
                    batch,
                    atlas,
                    style::value_rect(start, right, y),
                    &value,
                    (lit, live),
                );
            }
        }
        if let Some(tag) = tag {
            let tx = start - 6.0 - atlas.font.width(tag);
            batch.text_styled(
                atlas,
                &Text::literal(tag.to_owned()),
                tx,
                ty,
                style::warn(),
                true,
            );
        }
        // The name, cut short before the control and its tag where a translation runs long.
        let room = start - tag_w - 6.0 - left;
        let shown = Text::literal(style::fit(atlas, name, room));
        batch.text_styled(atlas, &shown, left, ty, color, true);
    }
    if focused {
        style::ring(
            batch,
            atlas,
            [rect[0] + 1.0, y, rect[2] - 2.0, style::ROW],
            style::WHITE,
        );
    }
}

/// A binding's reset button, at the end of its row at `y`.
fn reset_rect(cols: &Columns, y: f32) -> [f32; 4] {
    let right = cols.list_x + cols.list_w - RESET_INSET;
    [right - RESET_W, y + RESET_INSET, RESET_W, style::CONTROL_H]
}

/// Where `row`'s reset is, for a row that has one.
fn reset_of<R>(row: &Row<R>, cols: &Columns, y: f32) -> Option<[f32; 4]> {
    let shown = row.binding().is_some_and(|b| b.reset.shown());
    shown.then(|| reset_rect(cols, y))
}
/// What takes the focus on `row`: all a press on it takes, but short of its segments, which take
/// one by themselves. It stays the same size when the value changes, so the focus stays on it.
fn target_rect<R>(row: &Row<R>, cols: &Columns, y: f32) -> [f32; 4] {
    let [x, ry, w, h] = row_rect(row, cols, y);
    if row.segments.is_some() {
        return [x, ry, SEGMENTS_TARGET_W, h];
    }
    [x, ry, w, h]
}
/// Where the choices of a row that shows them all are, ending where its control does: `None`
/// where they don't fit beside its name (a translation, a narrow window), and it steps through
/// them between `<` `>` instead. A value that is none of them has a place after them.
fn segment_rects<R>(
    row: &Row<R>,
    atlas: &HudAtlas,
    cols: &Columns,
    y: f32,
) -> Option<Vec<[f32; 4]>> {
    let segments = row.segments.as_ref()?;
    let value = row.value_text().unwrap_or_default();
    let other = segments.picked.is_none().then_some(value.as_str());
    let labels = segments.choices.iter().map(|c| c.0.as_str()).chain(other);
    let widths: Vec<f32> = labels.map(|l| style::segment_w(atlas, l)).collect();
    let (tx, tw) = cols.track();
    let mut x = tx + tw - widths.iter().sum::<f32>();
    let name_end = cols.list_x + style::INSET + atlas.font.width(&row.name);
    if x < name_end + style::INSET {
        return None;
    }
    let top = y + (style::ROW - style::CONTROL_H) / 2.0;
    let place = |w: f32| {
        let rect = [x, top, w, style::CONTROL_H];
        x += w;
        rect
    };
    Some(widths.into_iter().map(place).collect())
}

/// What a row takes a press on: all of it but a binding's reset.
fn row_rect<R>(row: &Row<R>, cols: &Columns, y: f32) -> [f32; 4] {
    if let Some(slot) = row.slot {
        return slot_rect(row, cols, y, slot);
    }
    let resets = row.binding().is_some_and(|b| b.reset.shown());
    let [x, y, w, _] = short_of_reset(cols, y, resets);
    [x, y, w, row.h()]
}
/// Where a row sharing its line is: a palette's colours tile the width of the field under them.
fn slot_rect<R>(row: &Row<R>, cols: &Columns, y: f32, slot: (usize, usize)) -> [f32; 4] {
    if !matches!(row.value, Value::Swatch { .. }) {
        return cols.slot(y, slot);
    }
    let [x, _, w, _] = field_rect(cols, y);
    let each = w / slot.1.max(1) as f32;
    [x + slot.0 as f32 * each, y, each, style::ROW]
}
/// Where a [`Value::Field`]'s colours are in its row at `y`.
fn field_rect(cols: &Columns, y: f32) -> [f32; 4] {
    let [x, y, w, _] = cols.row(y);
    let inset = style::INSET + SUB_INDENT;
    [x + inset, y + 4.0, w - inset - style::INSET, FIELD_H - 8.0]
}
/// What a press at `(x, y)` picks on the field at `rect`: from its left and from its bottom, 0 to
/// 1 each, its edge for a drag past it.
fn field_at([rx, ry, rw, rh]: [f32; 4], (x, y): (f32, f32)) -> (f32, f32) {
    let across = ((x - rx) / rw).clamp(0.0, 1.0);
    (across, 1.0 - ((y - ry) / rh).clamp(0.0, 1.0))
}
/// The row at `y`, short of its reset button where it has one.
fn short_of_reset(cols: &Columns, y: f32, resets: bool) -> [f32; 4] {
    let [x, y, w, h] = cols.row(y);
    let w = if resets { w - RESET_W - RESET_GAP } else { w };
    [x, y, w, h]
}

/// A row's lit background while it is pointed at or focused.
/// It keeps a pixel clear on every side, of its group's panel and of the rules.
fn lit(batch: &mut HudBatch, atlas: &HudAtlas, [x, y, w, _]: [f32; 4]) {
    style::lit(batch, atlas, [x + 1.0, y + 1.0, w - 2.0, style::ROW - 2.0]);
}

/// A value to read ([`Value::Read`]) at `y`: its name, and the value at the right, cut short to
/// fit. `(label, name, value)`; `(hover, focused)`.
fn read_row(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    y: f32,
    (label, name, value): (&str, &str, &str),
    (hover, focused): (bool, bool),
    tint: Option<u32>,
) {
    let rect = cols.row(y);
    crate::widgets::record(label, rect, true);
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::button(label.to_owned(), rect, true)
            .hovered(hover)
            .focused(focused)
    });
    crate::widgets::target(rect);
    if hover || focused {
        lit(batch, atlas, rect);
    }
    let ty = y + ((style::ROW - 8.0) / 2.0).floor();
    let left = rect[0] + style::INSET;
    let name_w = atlas.font.width(name);
    let shown = Text::literal(name.to_owned());
    batch.text_styled(atlas, &shown, left, ty, style::WHITE, true);
    let room = rect[2] - 2.0 * style::INSET - name_w - 8.0;
    let value = style::fit(atlas, value, room);
    let vx = rect[0] + rect[2] - style::INSET - atlas.font.width(&value);
    batch.text_styled(
        atlas,
        &Text::literal(value),
        vx,
        ty,
        tint.unwrap_or_else(style::soft),
        true,
    );
    if focused {
        style::ring(
            batch,
            atlas,
            [rect[0] + 1.0, y, rect[2] - 2.0, style::ROW],
            style::WHITE,
        );
    }
}

/// A row sharing its line with others: a button across its share of the width (underlined in its
/// tint), or a note's text centred in it.
fn slot_row<R>(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    row: &Row<R>,
    rect: [f32; 4],
    (hover, focused): (bool, bool),
) {
    let [x, y, w, h] = rect;
    if row.value == Value::Note {
        crate::widgets::record(&row.name, rect, false);
        crate::widgets::narratable(|| crate::widgets::Narratable::text(row.name.clone(), rect));
        let shown = style::fit(atlas, &row.name, w - 4.0);
        let tx = x + ((w - atlas.font.width(&shown)) / 2.0).floor();
        let ty = y + ((h - 8.0) / 2.0).floor();
        let colour = row.tint.unwrap_or_else(style::muted);
        batch.text_styled(atlas, &Text::literal(shown), tx, ty, colour, true);
        return;
    }
    crate::widgets::record_with_id(
        row.agent_id,
        &row.name,
        rect,
        row.live,
        crate::widgets::Kind::Button,
    );
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::button(row.name.clone(), rect, row.live)
            .hovered(hover)
            .focused(focused)
    });
    crate::widgets::widget_cursor(hover, row.live);
    crate::widgets::target(rect);
    let lit = (hover || focused) && row.live;
    if let Value::Swatch { sample, picked } = row.value {
        let sample_rect = [x + 2.0, y + 4.0, w - 4.0, h - 8.0];
        style::swatch(batch, atlas, sample_rect, sample, (picked, lit));
        if focused {
            style::ring(batch, atlas, rect, style::WHITE);
        }
        return;
    }
    style::button_with_room(
        batch,
        atlas,
        rect,
        &Text::literal(row.name.clone()),
        (lit, row.live, false),
        0.0,
    );
    if let Some(tint) = row.tint {
        style::fill(batch, atlas, [x + 1.0, y + h - 3.0, w - 2.0, 2.0], tint);
    }
    if focused {
        style::ring(batch, atlas, rect, style::WHITE);
    }
}

/// A controller binding's row as the shell reads it ([`Shown::Pad`]).
struct PadRow<'a> {
    /// The whole caption, for the narrator and the widget tree.
    label: &'a str,
    name: &'a str,
    /// What the strip says, for the narrator.
    hint: &'a str,
    glyph: Option<Glyph>,
    waits: bool,
    shared: bool,
    reset: Reset,
    live: bool,
    /// The row and its reset: pointed at, focused.
    hover: (bool, bool),
    focus: (bool, bool),
}

/// A controller binding's row at `y`: its name, a chip with the bound button's art ("Not Bound"
/// while nothing is), marked "> <" in yellow while it waits and "[ ]" while its button does
/// something else too, and its reset at the end.
fn pad_row(batch: &mut HudBatch, atlas: &HudAtlas, cols: &Columns, y: f32, view: &PadRow) {
    let &PadRow {
        label,
        name,
        hint,
        glyph,
        waits,
        shared,
        reset,
        live,
        hover: (hover, reset_hover),
        focus: (focused, reset_focused),
    } = view;
    let rect = short_of_reset(cols, y, reset.shown());
    if live && (hover || focused) {
        lit(batch, atlas, rect);
    }
    crate::widgets::widget_cursor(hover, live);
    crate::widgets::record(label, rect, live);
    crate::widgets::narratable(|| {
        let mut n = crate::widgets::Narratable::button(label.to_owned(), rect, live)
            .hovered(hover)
            .focused(focused);
        n.hint = Some(hint.to_owned());
        n
    });
    if live {
        crate::widgets::target(rect);
    }
    // The chip: the button's art, or its name where there is no art or nothing is bound.
    let art = glyph.filter(|g| pad_glyph::art(atlas, *g).is_some());
    let text = match glyph {
        Some(g) => g.text().into_owned(),
        None => lang::get(NOT_BOUND),
    };
    let inner = match art {
        Some(g) => pad_glyph::width(atlas, g),
        None => atlas.font.width(&text),
    };
    let marks = match (waits, shared) {
        (true, _) => Some((">", "<")),
        (false, true) => Some(("[", "]")),
        (false, false) => None,
    };
    let mark_w = marks.map_or(0.0, |(open, close)| {
        atlas.font.width(open) + atlas.font.width(close) + 2.0 * PAD_MARK_GAP
    });
    let chip_w = (inner + mark_w + PAD_CHIP_PAD).max(PAD_CHIP_W);
    let chip = [
        rect[0] + rect[2] - chip_w - 2.0,
        y + (style::ROW - style::CONTROL_H) / 2.0,
        chip_w,
        style::CONTROL_H,
    ];
    // Text in the chip only where there is no art, yellow with its marks.
    let face = match (art, marks) {
        (Some(_), _) => Text::literal(String::new()),
        (None, Some(_)) => Text::literal(text).with_color(crate::text::YELLOW),
        (None, None) => Text::literal(text),
    };
    style::button(batch, atlas, chip, &face, (live && hover, live, false));
    let ty = y + ((style::ROW - 8.0) / 2.0).floor();
    let middle = chip[0] + chip[2] / 2.0;
    if let Some(g) = art {
        pad_glyph::draw(batch, atlas, g, (middle - inner / 2.0 + 1.0).floor(), ty);
    }
    if let Some((open, close)) = marks {
        let yellow = |mark: &str| Text::literal(mark.to_owned()).with_color(crate::text::YELLOW);
        let left = middle - inner / 2.0 - PAD_MARK_GAP - atlas.font.width(open);
        batch.text_styled(atlas, &yellow(open), left.floor(), ty, style::WHITE, true);
        let right = middle + inner / 2.0 + PAD_MARK_GAP;
        batch.text_styled(atlas, &yellow(close), right.ceil(), ty, style::WHITE, true);
    }
    let left = rect[0] + style::INSET;
    let color = if live { style::WHITE } else { style::muted() };
    let shown = Text::literal(style::fit(atlas, name, chip[0] - 6.0 - left));
    batch.text_styled(atlas, &shown, left, ty, color, true);
    if focused {
        style::ring(batch, atlas, rect, style::WHITE);
    }
    if !reset.shown() {
        return;
    }
    // The reset: a target only where it would do something.
    let resets = live && reset == Reset::Changed;
    let reset = reset_rect(cols, y);
    let reset_label = lang::get("controls.reset");
    let reset_hover = resets && reset_hover;
    crate::widgets::widget_cursor(reset_hover, resets);
    crate::widgets::record(&reset_label, reset, resets);
    crate::widgets::narratable(|| {
        let what = lang::tr("narrator.controls.reset", &[&name]);
        crate::widgets::Narratable::button(what, reset, resets)
            .hovered(reset_hover)
            .focused(reset_focused)
    });
    if resets {
        crate::widgets::target(reset);
    }
    let shown = Text::literal(reset_label);
    style::button(batch, atlas, reset, &shown, (reset_hover, resets, false));
    if reset_focused {
        style::ring(batch, atlas, reset, style::WHITE);
    }
}

/// Lines a screen shows under its page list (`Screen::side`), from the place of the `below`th page.
fn side_lines(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    below: usize,
    lines: &[String],
) {
    let [x, y, w, _] = cols.page(below);
    for (i, line) in lines.iter().enumerate() {
        let rect = [
            x + SIDE_INSET,
            y + SIDE_INSET + i as f32 * SIDE_LINE_H,
            w - 2.0 * SIDE_INSET,
            8.0,
        ];
        crate::widgets::record(line, rect, false);
        let shown = Text::literal(style::fit(atlas, line, rect[2]));
        batch.text_styled(atlas, &shown, rect[0], rect[1], style::muted(), true);
    }
}
/// A line under the page list: its inset, and its height.
const SIDE_INSET: f32 = 2.0;
const SIDE_LINE_H: f32 = 10.0;
/// A line naming a section of the page list, from the top of its place.
const HEADING_Y: f32 = 6.0;
/// What the narrator and the widget tree call the collapsed row's arrows: vanilla's words.
const PREVIOUS_PAGE: &str = "spectatorMenu.previous_page";
const NEXT_PAGE: &str = "spectatorMenu.next_page";

/// What a place in the page list is: a page, or, in its collapsed row, the shown page's name or
/// an arrow to the page before or after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Tab,
    Shown,
    Prev,
    Next,
}

/// The page list as laid out (`Shell::page_list`).
#[derive(Clone, Debug)]
pub(crate) struct PageList<P> {
    /// Where each page is picked, and as what.
    places: Vec<(P, [f32; 4], Part)>,
    /// The lines naming a section, and where.
    headings: Vec<(String, [f32; 4])>,
    /// The last section collapsed into one row, when the pages don't all fit, and its page.
    strip: Option<(tabs::Strip, P)>,
    /// The page it lights.
    lit: Option<P>,
    /// How many places it takes down the column.
    used: usize,
}
impl<P> Default for PageList<P> {
    fn default() -> Self {
        Self {
            places: Vec::new(),
            headings: Vec::new(),
            strip: None,
            lit: None,
            used: 0,
        }
    }
}

/// A place to pick in the collapsed row: the shown page's name, or an arrow to the page before
/// or after, for the pointer, the keyboard, a controller's focus and its bumpers (a `Tab` target,
/// lit for the open page), and the widget tree and narrator under `name`. The row draws the text
/// (`tabs::draw`); focused, `ring` is drawn round.
fn strip_place(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    (rect, ring): ([f32; 4], [f32; 4]),
    name: &str,
    (has, open, focused): (bool, bool, bool),
    cursor: (f32, f32),
) {
    register_tab(name, rect, (has, open, focused), cursor);
    if focused {
        style::ring(batch, atlas, ring, style::WHITE);
    }
}

/// A line naming the section of the page list under it, at the place `rect`.
fn heading(batch: &mut HudBatch, atlas: &HudAtlas, text: &str, [x, y, w, _]: [f32; 4]) {
    let rect = [x + SIDE_INSET, y + HEADING_Y, w - 2.0 * SIDE_INSET, 8.0];
    crate::widgets::record(text, rect, false);
    let shown = Text::literal(style::fit(atlas, text, rect[2]));
    batch.text_styled(atlas, &shown, rect[0], rect[1], style::muted(), true);
}

/// Vanilla's scroller, inside the panel's right edge, sized as `ui::Scroll` drags it.
pub(crate) fn scroller(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    content: f32,
    scroll: f32,
) {
    if !cols.scrolls() {
        return;
    }
    let Some((y, bar)) = ui::scrollbar_thumb(cols.top, cols.bottom, content, scroll) else {
        return;
    };
    let x = cols.bar_x();
    let height = cols.bottom - cols.top;
    crate::widgets::scroll_area(
        [
            cols.list_x,
            cols.top,
            x + style::SCROLLER_W - cols.list_x,
            height,
        ],
        scroll,
        content - height,
    );
    let track = [x, cols.top, style::SCROLLER_W, height];
    style::scroller(batch, atlas, track, [x, y, style::SCROLLER_W, bar]);
}

/// The last line that fits of a description with more to say: it doesn't just stop.
fn cut_off(line: &str) -> String {
    format!("{}…", line.trim_end())
}

/// The strip's text under its first line.
pub(crate) fn dock_note(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    text: String,
    warning: Option<&str>,
    color: u32,
) {
    let [x, y, w, _] = cols.dock;
    // A warning is its own first line, in the warning colour, so a long description cannot
    // push it out of the strip.
    let used = warning.is_some() as usize;
    if let Some(warning) = warning {
        let warning = style::fit(atlas, warning, w - 24.0);
        batch.text_styled(
            atlas,
            &Text::literal(warning),
            x + 12.0,
            y + 20.0,
            style::warn(),
            true,
        );
    }
    let room = cols.note_lines.saturating_sub(used);
    let lines = atlas.font.split(&Text::literal(text), w - 24.0);
    let cut = lines.len() > room;
    for (i, line) in lines.iter().take(room).enumerate() {
        let marked = (cut && i + 1 == room).then(|| Text::literal(cut_off(&line.plain())));
        batch.text_styled(
            atlas,
            marked.as_ref().unwrap_or(line),
            x + 12.0,
            y + 20.0 + (used + i) as f32 * NOTE_LINE_H,
            color,
            true,
        );
    }
}

/// Done, Undo or Apply at the foot of the page list, registered for a controller. Its label
/// leaves `room` at its left for a controller's glyph: a button that declared its job gets one,
/// as vanilla's do (`ui::action_button`), which a half-width Undo or Apply needs.
pub(crate) fn foot_button(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    cursor: (f32, f32),
    (focused, primary): (bool, bool),
    room: f32,
) {
    let [x, y, w, h] = rect;
    let hovered = ui::hovered(cursor, x, y, w, h);
    let hover = hovered || focused;
    crate::widgets::record(&label.plain(), rect, true);
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::button(label.plain(), rect, true)
            .hovered(hovered)
            .focused(focused)
    });
    crate::widgets::widget_cursor(hovered, true);
    crate::widgets::target(rect);
    style::button_with_room(batch, atlas, rect, label, (hover, true, primary), room);
}

/// Of the rows (their target, `y` and whether they can take the focus), those the keys reach.
/// Tab reaches all. The arrows (`near`) only reach the rows in view and the next live one past
/// either edge, which scrolls in, over any greyed ones: a row farther out sits under the tabs or
/// the buttons and would take the step from them.
pub(crate) fn reach<T>(
    rows: &[(T, f32, bool)],
    cols: &Columns,
    near: bool,
) -> std::ops::Range<usize> {
    let in_view = |y: f32| y + style::ROW > cols.top && y < cols.bottom;
    match rows.iter().position(|r| in_view(r.1)) {
        Some(first) if near => {
            let last = rows.iter().rposition(|r| in_view(r.1)).unwrap_or(first);
            let lo = rows[..first].iter().rposition(|r| r.2).unwrap_or(first);
            let hi = rows[last + 1..]
                .iter()
                .position(|r| r.2)
                .map_or(last, |i| last + 1 + i);
            lo..hi + 1
        }
        None if near => 0..0,
        _ => 0..rows.len(),
    }
}

/// Where Tab or Shift+Tab goes among `n` controls.
pub(crate) fn tab_step(n: usize, current: Option<usize>, shift: bool) -> usize {
    match (current, shift) {
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
        (None, false) => 0,
        (None, true) => n - 1,
    }
}

/// Where an arrow key goes among the controls. Nothing focused in view: going down, the first
/// setting from the view's top on (the next past its bottom where greyed rows fill it); going
/// up, the last one down to its bottom. `is_row`: a control that is a setting's row.
pub(crate) fn arrow_step<T: Copy>(
    controls: &[(T, [f32; 4])],
    current: Option<usize>,
    key: winit::keyboard::KeyCode,
    cols: &Columns,
    is_row: impl Fn(T) -> bool,
) -> Option<usize> {
    use crate::gamepad::Button as B;
    use winit::keyboard::KeyCode as K;
    let dir = match key {
        K::ArrowUp => B::DPadUp,
        K::ArrowDown => B::DPadDown,
        K::ArrowLeft => B::DPadLeft,
        _ => B::DPadRight,
    };
    match current {
        Some(i) => {
            let rects: Vec<[f32; 4]> = controls.iter().map(|f| f.1).collect();
            crate::gamepad::focus_step_rect(controls[i].1, dir, &rects)
        }
        None => {
            let mut rows = controls.iter().enumerate().filter(|(_, (t, _))| is_row(*t));
            let pick = if key == K::ArrowUp {
                rows.rfind(|(_, (_, [_, y, ..]))| *y + style::ROW <= cols.bottom)
            } else {
                rows.find(|(_, (_, [_, y, ..]))| *y >= cols.top)
            };
            pick.map(|(i, _)| i)
        }
    }
}

/// Scroll just enough to bring a row at `rect` into the list's view.
pub(crate) fn scroll_into_view(
    scroll: &mut ui::Scroll,
    [_, y, _, h]: [f32; 4],
    cols: &Columns,
    content: f32,
) {
    if y < cols.top {
        scroll.amount -= cols.top - y;
    } else if y + h > cols.bottom {
        scroll.amount += y + h - cols.bottom;
    }
    scroll.clamp(cols.top, cols.bottom, content);
}

// ---- A screen on the shell: it describes its rows, the shell does the rest ----

/// Pixels the list moves per wheel step or stick notch (`AbstractScrollArea`'s rate).
const SCROLL_RATE: f32 = 18.0;

/// A row's value, which says how the shell draws and drives it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    /// A tick box.
    Switch(bool),
    /// A value stepped between `<` `>`, as it reads now: a press steps it on, a Shift press back,
    /// and focused, Left and Right do the same.
    Choice(String),
    /// A slider: left and right step it (`steps`: its stops, else a pixel of the track), a press
    /// on the track sets it (a controller's focus does the same).
    Slider {
        position: f32,
        steps: Option<u32>,
        text: String,
    },
    /// A binding: a press makes the host wait for a key or a controller button
    /// ([`Output::Bind`]), and the row shows what it is bound to now ([`Binding`]).
    Binding(Binding),
    /// A value to read beside the name, which the focus reaches (unlike `Note`), so the strip and
    /// the narrator say what it is; nothing presses it.
    Read(String),
    /// A button across the row.
    Press,
    /// A colour: its code, to type over, and a sample of it. A press opens or closes its picker, the rows the
    /// screen puts under it (`Row::attached`).
    Colour {
        text: String,
        sample: style::Swatch,
        open: bool,
    },
    /// A colour of a palette, side by side with the others (`Row::slot`): a press picks it.
    Swatch { sample: style::Swatch, picked: bool },
    /// The colours of one hue, to press or drag on (`Screen::slide_field`): saturation from the
    /// left, brightness from the bottom. No focus reaches it, so a screen puts sliders for the
    /// same two under it.
    Field { hue: u32, at: (f32, f32) },
    /// A line to read, which no focus reaches (unlike `Read`) and nothing presses.
    Note,
}

/// What a binding row waits for once pressed, by the name the host binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Capture {
    /// A key or a mouse button, as on Key Binds (`OptionsUi::selected_key`): Escape unbinds.
    Key(&'static str),
    /// A controller button for a gameplay action (`OptionsUi::selected_pad_action`): the game binds
    /// the next button pressed (Start included, so it stays remappable); a click or another key
    /// ends the wait without binding, and Escape unbinds, as on Key Binds.
    Pad(&'static str),
}

/// What a binding row is bound to now.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shown {
    /// The key's name, as Key Binds shows it.
    Key(String),
    /// The controller button's glyph, drawn as its art; `None` while nothing is bound. No pad
    /// button is reserved to cancel the wait, so every button stays bindable.
    Pad { glyph: Option<Glyph> },
}

/// A binding row's value ([`Value::Binding`]). The screen says what it binds and what it is bound
/// to; the shell starts the wait, shows it ("> A <"), draws the button, says in the strip that
/// it isn't bound or what else its button does, and draws the row's reset.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Binding {
    pub(crate) capture: Capture,
    pub(crate) shown: Shown,
    /// What else the same button does, by name: shown in the strip, and the button in yellow.
    pub(crate) shared: Vec<String>,
    /// Its reset button at the row's end (`Screen::reset`).
    pub(crate) reset: Reset,
}
/// A binding row's reset button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reset {
    /// The row has none (a key, as Key Binds lists it).
    None,
    /// Greyed: the binding is its default already.
    Default,
    /// Live: the binding differs from its default.
    Changed,
}
impl Reset {
    /// The row has a reset button, live or not.
    fn shown(self) -> bool {
        self != Reset::None
    }
}
impl Binding {
    /// A key's binding, as Key Binds lists it: no reset of its own.
    pub(crate) fn key(name: &'static str, shown: String) -> Self {
        Self {
            capture: Capture::Key(name),
            shown: Shown::Key(shown),
            shared: Vec::new(),
            reset: Reset::None,
        }
    }
    /// What it reads as, for the narrator and the widget tree: a pad's shared button in brackets,
    /// as the row draws it in yellow.
    fn text(&self) -> String {
        match &self.shown {
            Shown::Key(text) => text.clone(),
            Shown::Pad { glyph, .. } => {
                let name = glyph.map_or_else(|| lang::get(NOT_BOUND), |g| g.text().into_owned());
                if self.shared.is_empty() {
                    name
                } else {
                    format!("[ {name} ]")
                }
            }
        }
    }
    /// What the strip says about it while `waiting`, else when it isn't bound or shares its
    /// button; `None` leaves the row's own description.
    fn note(&self, waiting: bool) -> Option<String> {
        match (&self.shown, waiting) {
            (Shown::Pad { .. }, true) => Some(lang::get(WAITING_PAD)),
            (Shown::Pad { glyph: None, .. }, false) => Some(lang::get(UNBOUND)),
            _ if !self.shared.is_empty() => Some(lang::tr(SHARED, &[&self.shared.join(", ")])),
            _ => None,
        }
    }
}
/// Vanilla's word for a key bound to nothing.
const NOT_BOUND: &str = "key.keyboard.unknown";
/// The strip while a controller button is awaited: how the wait ends without binding.
const WAITING_PAD: &str = "Press the button for this. A click or a key cancels it.";
/// The strip over a binding with no button.
const UNBOUND: &str = "Not bound: press this row, then the button that should do it.";
/// The strip over a binding whose button does other things too.
const SHARED: &str = "This button also does: %s";
/// A pad binding's chip, at least: wide enough for most labels in vanilla's font.
const PAD_CHIP_W: f32 = 56.0;
/// A pad binding's chip around its art or text, and the room for the marks ("> <", "[ ]").
const PAD_CHIP_PAD: f32 = 8.0;
/// Clear of the art's edge, which its sprite draws past (`pad_glyph::rect`).
const PAD_MARK_GAP: f32 = 5.0;
/// A binding's reset button at the row's end, and the gap left before it.
const RESET_W: f32 = 36.0;
const RESET_GAP: f32 = 4.0;
/// The reset button's inset from the list's right edge.
const RESET_INSET: f32 = 2.0;
/// A [`Value::Field`]'s height.
const FIELD_H: f32 = 64.0;
/// How far in a setting of the row above starts (`Row::sub`).
const SUB_INDENT: f32 = 10.0;
/// The part of a row with segments that takes the focus: its name's end of the row.
const SEGMENTS_TARGET_W: f32 = 48.0;
/// The strip's line about the default, at its right.
const DEFAULT: &str = "Default: %s";

/// The choices of a row that shows them all side by side, to pick one with a press.
#[derive(Clone, Debug, Default)]
pub(crate) struct Segments {
    /// Each choice, and what it does, for the strip.
    pub(crate) choices: Vec<(String, String)>,
    /// Which one is chosen; the row's value is something else when none is ("Custom").
    pub(crate) picked: Option<usize>,
}
impl Segments {
    /// Draws them at `rects` (`segment_rects`), and records each for the widget tree. The row's
    /// own target takes a controller's focus, whose Left and Right step it.
    fn draw(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        rects: &[[f32; 4]],
        value: &str,
        (live, pointer): (bool, Option<(f32, f32)>),
    ) {
        for (i, &rect) in rects.iter().enumerate() {
            let choice = self.choices.get(i);
            let label = choice.map_or(value, |c| c.0.as_str());
            let picked = self.picked.unwrap_or(self.choices.len()) == i;
            let hover = live && choice.is_some() && at_rect(pointer, rect);
            style::segment(batch, atlas, rect, label, (picked, hover, live));
        }
    }
}
fn at_rect(pointer: Option<(f32, f32)>, [x, y, w, h]: [f32; 4]) -> bool {
    pointer.is_some_and(|at| ui::hovered(at, x, y, w, h))
}

/// A row as a screen describes it, built afresh from the settings each time it is read.
#[derive(Clone, Debug)]
pub(crate) struct Row<R> {
    pub(crate) id: R,
    pub(crate) agent_id: Option<&'static str>,
    pub(crate) name: String,
    pub(crate) value: Value,
    /// What it does: found by the search, and shown in the strip.
    pub(crate) about: String,
    /// What the chosen value does, for a row whose values each do something different: shown in
    /// the strip instead of `about`.
    pub(crate) chosen: Option<String>,
    /// Can be used now (a setting of a switch that is off can't).
    pub(crate) live: bool,
    /// Why it is unavailable or has no effect. Only `live` controls input.
    pub(crate) why: Option<String>,
    /// What it costs, beside its name in the strip.
    pub(crate) cost: Option<style::Cost>,
    /// A note shown above its description in the strip, in the warning colour, so a choice
    /// that draws less than it promises says why before the description runs out of lines.
    pub(crate) warning: Option<String>,
    /// A short tag beside its control, in the warning colour (for example why it needs a
    /// restart).
    pub(crate) tag: Option<String>,
    /// Which of the rows side by side on one line this is (`index`, `count`); each takes its share
    /// of the width. Every row of a line but the first goes after it in the group.
    pub(crate) slot: Option<(usize, usize)>,
    /// A colour for its value (or a note's text, or a button's underline).
    pub(crate) tint: Option<u32>,
    /// Its default as it would read, for a row that has one: the strip says it.
    pub(crate) default: Option<String>,
    /// Its choices, shown all at once (`Screen::pick`), for a [`Value::Choice`].
    pub(crate) segments: Option<Segments>,
    /// A setting of the row above it: its name starts further in.
    pub(crate) sub: bool,
    /// Left out unless it is searched for (a setting of a switch that is off).
    pub(crate) folded: bool,
    /// A part of the row before it: a search that finds that one shows this too, and only then.
    pub(crate) attached: bool,
    /// The colours its slider goes through, evenly spaced.
    pub(crate) ramp: Option<Vec<u32>>,
}
impl<R> Row<R> {
    pub(crate) fn new(id: R, name: String, value: Value) -> Self {
        Self {
            id,
            agent_id: None,
            name,
            value,
            about: String::new(),
            chosen: None,
            live: true,
            why: None,
            cost: None,
            warning: None,
            tag: None,
            slot: None,
            tint: None,
            default: None,
            segments: None,
            sub: false,
            folded: false,
            attached: false,
            ramp: None,
        }
    }
    /// Its height in the list.
    fn h(&self) -> f32 {
        match self.value {
            Value::Field { .. } => FIELD_H,
            _ => style::ROW,
        }
    }
    /// Side by side with the rest of its line.
    pub(crate) fn slot(mut self, index: usize, count: usize) -> Self {
        self.slot = Some((index, count));
        self
    }
    pub(crate) fn tint(mut self, colour: u32) -> Self {
        self.tint = Some(colour);
        self
    }
    pub(crate) fn about(mut self, about: String) -> Self {
        self.about = about;
        self
    }
    pub(crate) fn live(mut self, live: bool) -> Self {
        self.live = live;
        self
    }
    /// Greyed, saying why, while there is a reason it can't be used.
    pub(crate) fn blocked(mut self, why: Option<String>) -> Self {
        self.live = why.is_none();
        self.why = why;
        self
    }
    /// Explain an ineffective choice without disabling the control.
    pub(crate) fn inactive(mut self, reason: Option<&str>) -> Self {
        if let Some(reason) = reason {
            let tag = lang::get("Inactive");
            self.why = Some(crate::widgets::join_for_narration(&[
                &tag,
                &lang::get(reason),
            ]));
            if self.value == Value::Switch(true) {
                self.tag = Some(tag);
            }
        }
        self
    }
    pub(crate) fn cost(mut self, cost: style::Cost) -> Self {
        self.cost = Some(cost);
        self
    }
    /// Its whole caption ("Name: value"), for the narrator and the widget tree.
    fn label(&self, value: Option<&str>) -> String {
        match value {
            Some(value) => Text::option_name_value(
                Text::literal(self.name.clone()),
                Text::literal(value.to_owned()),
            )
            .plain(),
            None => self.name.clone(),
        }
    }
    /// What the strip says about it.
    fn described(&self) -> &str {
        self.chosen.as_deref().unwrap_or(&self.about)
    }
    /// Its value as text, where it has one.
    pub(crate) fn value_text(&self) -> Option<String> {
        match &self.value {
            Value::Switch(on) => Some(if *on {
                lang::get_or("On", "On")
            } else {
                lang::get_or("Off", "Off")
            }),
            Value::Choice(text)
            | Value::Slider { text, .. }
            | Value::Read(text)
            | Value::Colour { text, .. } => Some(text.clone()),
            Value::Binding(binding) => Some(binding.text()),
            Value::Press | Value::Note | Value::Swatch { .. } | Value::Field { .. } => None,
        }
    }
    /// Whether its reset would do something now.
    fn resets(&self) -> bool {
        let binding = self.binding().is_some_and(|b| b.reset == Reset::Changed);
        self.live && binding
    }
    /// Its binding, for a binding row.
    fn binding(&self) -> Option<&Binding> {
        match &self.value {
            Value::Binding(binding) => Some(binding),
            _ => None,
        }
    }
}

/// Rows under a group's name (a language key).
pub(crate) struct Group<R> {
    pub(crate) name: &'static str,
    pub(crate) rows: Vec<Row<R>>,
}

/// A page of a screen. A screen of one page shows no page list.
pub(crate) struct Sheet<P, R> {
    pub(crate) id: P,
    pub(crate) name: String,
    /// What the page holds, in the strip while no row is pointed at.
    pub(crate) about: String,
    /// A note above the page's description in the strip, in the warning colour.
    pub(crate) warning: Option<String>,
    pub(crate) groups: Vec<Group<R>>,
    /// In the page list. A page out of it opens from a row that links to it (`Screen::link`),
    /// and the list lights the page that link was followed from.
    pub(crate) listed: bool,
    /// A line in the page list over this page, starting a section of it ("BSL settings"). When the
    /// pages don't fit, the last section collapses into one row.
    pub(crate) heading: Option<String>,
}
impl<P, R> Sheet<P, R> {
    /// A page in the page list, with no line over it.
    pub(crate) fn new(id: P, name: String, about: String, groups: Vec<Group<R>>) -> Self {
        Self {
            id,
            name,
            about,
            warning: None,
            groups,
            listed: true,
            heading: None,
        }
    }
}

/// What the host of a screen does after an interaction.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Output {
    /// Passed on to the game as it is.
    Event(crate::options_ui::Event),
    /// Wait for what a binding row binds: a key or a mouse button, or a controller button.
    Bind(Capture),
    /// Open another options page over this one.
    Push(crate::options_ui::Page),
    /// Leave the screen.
    Done,
}
const CLICK: Output = Output::Event(crate::options_ui::Event::ButtonClick);
/// The foot's buttons, by their language keys.
const UNDO: &str = "Undo";
const APPLY: &str = "Apply";
const DONE: &str = "Done";
const DRAGGED: Output = Output::Event(crate::options_ui::Event::SliderDrag);

/// What a settings screen says. To add one: describe its pages here, keep a [`Shell`] of it on
/// `OptionsUi`, and name it in `OptionsUi::shell` and `shell_mut`, which every input path goes
/// through: it can't take the wheel and miss the stick.
pub(crate) trait Screen {
    type Page: Copy + PartialEq;
    type Row: Copy + PartialEq;
    /// The language key of the name under the mark.
    fn title(&self) -> &'static str;
    /// The lines of description the strip should hold.
    fn note_lines(&self) -> usize {
        NOTE_LINES
    }
    fn sheets(&self, s: &Settings) -> Vec<Sheet<Self::Page, Self::Row>>;
    /// A fingerprint ([`stamp_of`]) of what `sheets` reads that can change while the screen is
    /// open, besides through `press`, `slide` and `wheel_step` (the shell builds again after
    /// those): the rows are built again only when it changes, or the search, the page, the size or
    /// the language does.
    fn stamp(&self, s: &Settings) -> u64;
    /// A row was pressed (`back`: Shift held); the shell has played the click.
    fn press(&mut self, s: &mut Settings, row: Self::Row, back: bool) -> Vec<Output>;
    /// A press (A, Enter, a click, not Left or Right nor a Shift press) on a choice row: `None`
    /// steps it as Right does; a screen with a list of its values opens it here.
    fn choose(&mut self, _s: &mut Settings, _row: Self::Row) -> Option<Vec<Output>> {
        None
    }
    /// A slider row moved to `position`.
    fn slide(&mut self, _s: &mut Settings, _row: Self::Row, _position: f32) {}
    /// A [`Value::Field`] row pressed or dragged on: how far `at` is from its left and from its
    /// bottom, 0 to 1 each.
    fn slide_field(&mut self, _s: &mut Settings, _row: Self::Row, _at: (f32, f32)) {}
    /// What a [`Value::Colour`] row's code is now, typed or pasted; one that means nothing yet
    /// changes nothing.
    fn entered(&mut self, _s: &mut Settings, _row: Self::Row, _text: &str) -> Vec<Output> {
        Vec::new()
    }
    /// A slider let go of, or stepped by a key: what its change does now that it is done (a
    /// Horizon shader pack saves its options once a drag, not on every move).
    fn slider_released(&mut self) -> Vec<Output> {
        Vec::new()
    }
    /// The page a row opens, for a row that links to one: the shell opens it, and Escape goes
    /// back to the page the link was on.
    fn link(&self, _row: Self::Row) -> Option<Self::Page> {
        None
    }
    /// The wheel over a row, with the "Scroll wheel changes settings" extra on: `None` leaves it
    /// to scroll the list.
    fn wheel_step(
        &mut self,
        _s: &mut Settings,
        _row: Self::Row,
        _back: bool,
    ) -> Option<Vec<Output>> {
        None
    }
    /// The `index`th of a row's segments was pressed.
    fn pick(&mut self, _s: &mut Settings, _row: Self::Row, _index: usize) -> Vec<Output> {
        Vec::new()
    }
    /// A row's reset was pressed: its binding goes back to its default.
    fn reset(&mut self, _s: &mut Settings, _row: Self::Row) -> Vec<Output> {
        Vec::new()
    }
    /// Lines under the page list: whose settings these are, say.
    fn side(&self) -> Vec<String> {
        Vec::new()
    }
    /// Whether the screen has Undo, which puts back what it changed (`undo`) since it opened.
    fn undoes(&self) -> bool {
        false
    }
    /// Undo: put back, from the settings as the screen opened (`before`), what it changes, and say
    /// what else that does (besides the click and `Event::Changed`).
    fn undo(&mut self, _s: &mut Settings, _before: &Settings) -> Vec<Output> {
        Vec::new()
    }
    /// Whether changes wait for Apply, which the foot shows while they do.
    fn pending(&self, _s: &Settings) -> bool {
        false
    }
    /// Apply: what the changes that wait for it do now.
    fn apply(&mut self, _s: &mut Settings) -> Vec<Output> {
        Vec::new()
    }
    /// Whether what a row did (its outputs) is a change Undo puts back.
    fn changes(&self, outputs: &[Output]) -> bool {
        changes_settings(outputs)
    }
    /// Whether what the screen changes differs now from `before`, for a screen that can tell:
    /// Undo then shows exactly while it would do something, a binding the host made (the game
    /// binds a controller button) included, and a value stepped back isn't a change. `None`
    /// leaves it to `changes`.
    fn differs(&self, _s: &Settings, _before: &Settings) -> Option<bool> {
        None
    }
}

/// Whether `outputs` say a setting changed, or a key is being bound to one.
pub(crate) fn changes_settings(outputs: &[Output]) -> bool {
    use crate::options_ui::Event;
    let changed = |output: &Output| {
        matches!(
            output,
            Output::Bind(_) | Output::Event(Event::Changed | Event::SliderDrag)
        )
    };
    outputs.iter().any(changed)
}

/// A fingerprint of `parts` for [`Screen::stamp`]: their `Debug` text, hashed as it is written,
/// without keeping it.
pub(crate) fn stamp_of(parts: &impl std::fmt::Debug) -> u64 {
    use std::{fmt::Write, hash::Hasher};
    struct Hashing(std::collections::hash_map::DefaultHasher);
    impl Write for Hashing {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0.write(text.as_bytes());
            Ok(())
        }
    }
    let mut hashing = Hashing(Default::default());
    // Writing into a hasher can't fail.
    let _ = write!(hashing, "{parts:?}");
    hashing.0.finish()
}

/// A [`Shell`] of any screen, as `OptionsUi` drives it.
pub(crate) trait Hosted {
    /// The screen opens, afresh.
    fn open(&mut self);
    /// Where the screen asked the focus to open (`Shell::focus_soon`), for a controller's focus
    /// to land there too.
    fn opened_focus(&self) -> Option<[f32; 4]>;
    fn clear_opened_focus(&mut self);
    /// The clicks until it is set back are a controller's Left or Right: on a choice they step
    /// it, as the arrow keys do, rather than press it.
    fn clicks_step(&mut self, on: bool);
    /// The clicks until it is set back are a touch press: slider presses grab
    /// without the value jumping to the finger.
    fn touch_relative_drag(&mut self, on: bool);
    /// `waiting`: the binding the host waits on.
    fn discard_draw(&mut self);
    fn draw_background(
        &mut self,
        s: &Settings,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        in_world: bool,
        waiting: Option<Capture>,
    );
    fn draw_contents(&mut self, batch: &mut HudBatch, atlas: &HudAtlas, cursor: (f32, f32));
    #[cfg(test)]
    fn draw_test_frame(
        &mut self,
        s: &Settings,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        cursor: (f32, f32),
        in_world: bool,
        waiting: Option<Capture>,
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
    ) {
        self.draw_background(s, batch, atlas, in_world, waiting);
        phases(crate::screen_draw::RenderPhase::Background, batch);
        self.draw_contents(batch, atlas, cursor);
        phases(crate::screen_draw::RenderPhase::Foreground, batch);
    }
    /// A press (or a drag with `drag`) at `at`.
    fn click(
        &mut self,
        s: &mut Settings,
        at: (f32, f32),
        size: (f32, f32),
        drag: bool,
        right: bool,
        shift: bool,
    ) -> Vec<Output>;
    /// Lets go of a slider or the scrollbar: for a slider (it plays its click), what its change
    /// does now (`Screen::slider_released`).
    fn release(&mut self) -> Option<Vec<Output>>;
    /// A controller's or the keyboard's focus is on the row at `rect`: if the list hides part of
    /// it, it scrolls all into view (`AbstractSelectionList.setSelected`). How far the row moved
    /// down, when it moved.
    fn reveal(&mut self, s: &Settings, size: (f32, f32), rect: [f32; 4]) -> Option<f32>;
    /// The mouse wheel at `at`: it scrolls, unless the row under it takes the step (`wheel_step`).
    fn wheel(
        &mut self,
        s: &mut Settings,
        size: (f32, f32),
        at: (f32, f32),
        amount: f32,
    ) -> Vec<Output>;
    /// The one way a list scrolls: the wheel, a right stick and a D-pad past the view's edge.
    fn scroll(&mut self, s: &Settings, size: (f32, f32), amount: f32);
    /// Typing in the search field, Tab and the arrows between controls, Left and Right on a
    /// slider or a choice, Enter or Space to press, Escape to leave.
    fn key(
        &mut self,
        s: &mut Settings,
        key: winit::keyboard::KeyCode,
        text: Option<&str>,
        shift: bool,
        size: (f32, f32),
    ) -> Vec<Output>;
    /// Whether the search field takes the keys.
    fn typing(&self) -> bool;
    /// A key or the pad moved the focus away: the search field stops taking the keys.
    fn blur_search(&mut self);
    /// Text typed into the search field (the keyboard, a controller's on-screen keyboard).
    fn type_text(&mut self, text: &str);
    /// Tells the screen what was typed in a [`Value::Colour`] row (by `type_text`, `shortcut` or a
    /// key), and says what that did.
    fn take_typed(&mut self, s: &mut Settings) -> Vec<Output>;
    /// Ctrl+A/C/V/X in the search field.
    fn shortcut(
        &mut self,
        shortcut: crate::clipboard::EditShortcut,
        clipboard: &mut dyn crate::clipboard::Clipboard,
    ) -> bool;
}

/// What the keyboard or a controller can focus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Target<P, R> {
    Row(R),
    /// A row's reset button.
    Reset(R),
    Page(P),
    Search,
    Undo,
    Apply,
    Done,
}

/// A page as the page list and the strip read it.
struct PageOf<P> {
    id: P,
    name: String,
    /// What it holds.
    about: String,
    /// A note shown above `about` in the warning colour.
    warning: Option<String>,
    listed: bool,
    heading: Option<String>,
}

/// A screen as this moment's settings describe it, laid out.
struct View<P, R> {
    cols: Columns,
    /// Every page.
    pages: Vec<PageOf<P>>,
    rows: Vec<Row<R>>,
    /// The list; a line's setting is an index into `rows`.
    lines: Vec<Line<P, usize>>,
    content: f32,
}

impl<P: PartialEq, R> View<P, R> {
    fn page_name(&self, page: P) -> String {
        self.pages
            .iter()
            .find(|p| p.id == page)
            .map(|p| p.name.clone())
            .unwrap_or_default()
    }
}

/// What a [`View`] was built for: when any of it changes, the rows are built again.
#[derive(PartialEq)]
struct Built<P, R> {
    stamp: u64,
    /// Which language the rows' text is in (`lang::generation`).
    language: u64,
    size: (f32, f32),
    query: String,
    page: Option<P>,
    /// While searching, the rows the focus and a drag keep in the list.
    kept: (Option<R>, Option<R>),
}

/// A [`Value::Colour`] row's code while it is typed in.
struct Entry<R> {
    row: R,
    edit: ui::EditBox,
    /// Changed since the screen was last told (`Hosted::take_typed`).
    typed: bool,
}
/// The longest text an entry takes, in characters.
const ENTRY_MAX: usize = 32;
/// An entry's field, and its gap to the colour's sample.
const ENTRY_W: f32 = 60.0;
const ENTRY_GAP: f32 = 4.0;
/// Where a colour's code is typed, before its sample, on its row at `y`.
fn code_rect(cols: &Columns, y: f32) -> [f32; 4] {
    let (tx, tw) = cols.track();
    let sample = style::colour_sample(tx + tw, y);
    let top = y + (style::ROW - style::CONTROL_H) / 2.0;
    let left = sample[0] - ENTRY_GAP - ENTRY_W;
    [left, top, ENTRY_W, style::CONTROL_H]
}
/// An entry's text box, at the size its row draws it.
fn entry_box(value: &str) -> ui::EditBox {
    let mut edit = ui::EditBox::new(0.0, 0.0, ENTRY_W - 10.0, 8.0);
    edit.max_length = ENTRY_MAX;
    edit.bordered = false;
    edit.focused = false;
    edit.set_value(value);
    edit
}

/// A screen on the shell, with all that isn't the screen's: where the list is, what has the focus,
/// what is held and what is searched.
pub(crate) struct Shell<S: Screen> {
    pub(crate) screen: S,
    scroll: ui::Scroll,
    dragging: Option<S::Row>,
    /// A touch press is driving: slider presses grab without the value
    /// jumping to the finger (menu touch, parts 9a/11b).
    pub(crate) touch_relative_drag: bool,
    /// How far the finger sat from the grabbed slider's position.
    touch_grab: Option<f32>,
    focus: Option<Target<S::Page, S::Row>>,
    /// The focus came from this screen's keys, so it shows. A click only leaves it for the next
    /// key to go on from: a controller presses with a click and moves its own focus, which would
    /// leave this one lit on the row it pressed.
    keyed: bool,
    /// Left and Right move the focused slider rather than the focus.
    can_change_value: bool,
    search: ui::EditBox,
    /// The page the plate shows, alone, while nothing is searched; `None` is the first.
    page: Option<S::Page>,
    /// While searching, the page last picked in the page list: current until the list scrolls.
    picked: Option<S::Page>,
    waiting: Option<Capture>,
    /// The rows as last built, and what for.
    built: Option<(Built<S::Page, S::Row>, Arc<View<S::Page, S::Row>>)>,
    /// This frame's prepared view, consumed before the foreground hook.
    frame_draw: Option<Arc<View<S::Page, S::Row>>>,
    /// The [`Value::Colour`] row whose code is being typed.
    entry: Option<Entry<S::Row>>,
    /// The settings as the screen found them, for Undo (`Screen::undoes`), and whether it
    /// changed them since.
    before: Option<Box<Settings>>,
    changed: bool,
    /// A row to put the focus on, scrolled into view, at the next draw, and where it went.
    focus_next: Option<S::Row>,
    focus_opened: Option<(S::Row, [f32; 4])>,
    /// A colour whose picker just opened: the next draw scrolls the picker into view.
    unfold: Option<S::Row>,
    /// Clicks are a controller's Left or Right (`Hosted::clicks_step`).
    clicks_step: bool,
    /// The pages links were followed from, to go back to with Escape (`Screen::link`).
    path: Vec<S::Page>,
    /// Changes wait for Apply (`Screen::pending`).
    pending: bool,
    /// The page list as last drawn: what a press or a key picks is what is on the screen (the
    /// collapsed row's arrows sit either side of a name as wide as the font draws it).
    drawn: Option<PageList<S::Page>>,
    /// The segments as last drawn: a press picks what is on the screen, which the font lays out.
    drawn_segments: Vec<(S::Row, Vec<[f32; 4]>)>,
    /// The last open tab and its y, for sliding the highlight when the tab changes.
    lit_tab: Option<(S::Page, f32)>,
    /// Active tab-highlight slide (`from_y`, `to_y`, `started_at`), cleared once settled.
    tab_slide: Option<(f32, f32, std::time::Instant)>,
}
impl<S: Screen + Default> Default for Shell<S> {
    fn default() -> Self {
        let mut search = ui::EditBox::new(0.0, 0.0, 0.0, 8.0);
        search.bordered = false;
        search.focused = false;
        search.message = lang::get("Search options");
        Self {
            screen: S::default(),
            scroll: ui::Scroll::default(),
            dragging: None,
            touch_relative_drag: false,
            touch_grab: None,
            focus: None,
            keyed: false,
            can_change_value: false,
            search,
            page: None,
            picked: None,
            waiting: None,
            built: None,
            frame_draw: None,
            entry: None,
            before: None,
            changed: false,
            focus_next: None,
            focus_opened: None,
            unfold: None,
            clicks_step: false,
            path: Vec::new(),
            pending: false,
            drawn: None,
            drawn_segments: Vec::new(),
            lit_tab: None,
            tab_slide: None,
        }
    }
}
impl<S: Screen> Shell<S> {
    /// Put the focus on `row` as the keyboard would, scrolled into view, once it is drawn.
    pub(crate) fn focus_soon(&mut self, row: S::Row) {
        self.focus_next = Some(row);
    }
    fn query(&self) -> String {
        self.search.value.trim().to_lowercase()
    }
    fn shows_focus(&self, target: Target<S::Page, S::Row>) -> bool {
        self.keyed && self.focus == Some(target)
    }
    /// The screen's rows now, built again only when what they were built for changed
    /// ([`Built`]). The scroll is kept within them.
    fn view(&mut self, s: &Settings, size: (f32, f32)) -> Arc<View<S::Page, S::Row>> {
        let query = self.query();
        let searching = !query.is_empty();
        let focused = match self.focus {
            Some(Target::Row(row)) if searching => Some(row),
            _ => None,
        };
        let key = Built {
            stamp: self.screen.stamp(s),
            language: lang::generation(),
            size,
            query,
            page: self.page,
            kept: (focused, self.dragging.filter(|_| searching)),
        };
        let view = match &self.built {
            Some((built, view)) if *built == key => view.clone(),
            _ => {
                let view = Arc::new(self.build(s, size));
                self.built = Some((key, view.clone()));
                view
            }
        };
        self.scroll
            .clamp(view.cols.top, view.cols.bottom, view.content);
        // A page gone (another shader pack has fewer screens): the first page opens.
        if let Some(page) = self.page
            && !view.pages.iter().any(|p| p.id == page)
        {
            self.page = None;
            self.path.clear();
        }
        view
    }
    /// A row may read otherwise now: the screen changed something.
    fn rebuild(&mut self) {
        self.built = None;
    }
    /// A row did `outputs`: it reads anew, and Undo has something to put back if they changed it.
    fn did(&mut self, outputs: &[Output]) {
        self.rebuild();
        // Only a screen with Undo has something for it to put back.
        if self.screen.undoes() && self.screen.changes(outputs) {
            self.changed = true;
        }
    }
    /// Remember the settings before the first change, for Undo, and ask a screen that can tell
    /// whether they differ now (`Screen::differs`).
    fn keep(&mut self, s: &Settings) {
        self.pending = self.screen.pending(s);
        if !self.screen.undoes() {
            return;
        }
        let before = self.before.get_or_insert_with(|| Box::new(s.clone()));
        if let Some(differs) = self.screen.differs(s, before) {
            self.changed = differs;
        }
    }
    /// Undo, gone once it has put the settings back.
    fn undo(&mut self, s: &mut Settings) -> Vec<Output> {
        let mut outputs = vec![CLICK, Output::Event(crate::options_ui::Event::Changed)];
        if let Some(before) = self.before.take() {
            outputs.extend(self.screen.undo(s, &before));
            self.before = Some(before);
        }
        self.changed = false;
        self.rebuild();
        outputs
    }
    /// Apply, which stays while the screen says changes wait for it.
    fn apply(&mut self, s: &mut Settings) -> Vec<Output> {
        let mut outputs = vec![CLICK];
        outputs.extend(self.screen.apply(s));
        self.rebuild();
        outputs
    }
    /// A page the screen pushed over itself changed what Undo puts back.
    pub(crate) fn changed_elsewhere(&mut self) {
        self.did(&[Output::Event(crate::options_ui::Event::Changed)]);
    }
    /// Open at `page`.
    pub(crate) fn show(&mut self, page: S::Page) {
        self.page = Some(page);
        self.path.clear();
    }
    /// Follow `row`'s link to `page`: it opens alone, and Escape comes back to the page the row
    /// is on (while searching, the page it was found on).
    fn follow(&mut self, row: S::Row, page: S::Page) -> Vec<Output> {
        let on = self.built.as_ref().and_then(|(_, view)| {
            let mut lines = view.lines.iter();
            let line = lines.find(|l| l.setting.is_some_and(|i| view.rows[i].id == row));
            line.map(|l| l.page)
        });
        if let Some(from) = on.or(self.page) {
            self.path.push(from);
        }
        self.page = Some(page);
        self.scroll.amount = 0.0;
        self.search.set_value("");
        self.picked = None;
        self.focus = None;
        self.can_change_value = false;
        self.rebuild();
        vec![CLICK]
    }
    /// The screen's rows: the open page's or, while searching, every page's whose name or
    /// description has the search in it, under their pages' names. The row being changed stays
    /// whatever it reads now.
    fn build(&self, s: &Settings, (w, h): (f32, f32)) -> View<S::Page, S::Row> {
        let cols = Columns::of(w, h).with_note_lines(self.screen.note_lines());
        let query = self.query();
        let sheets = self.screen.sheets(s);
        let open = self
            .page
            .filter(|&page| sheets.iter().any(|sheet| sheet.id == page));
        let open = open.or(sheets.first().map(|sheet| sheet.id));
        let mut pages = Vec::new();
        let mut rows = Vec::new();
        let mut lines = Lines::new();
        for sheet in sheets {
            pages.push(PageOf {
                id: sheet.id,
                name: sheet.name,
                about: sheet.about,
                warning: sheet.warning,
                listed: sheet.listed,
                heading: sheet.heading,
            });
            if query.is_empty() && open != Some(sheet.id) {
                continue;
            }
            let mut titled = query.is_empty();
            for group in sheet.groups {
                let mut indices = Vec::new();
                let mut shown = false;
                for row in group.rows {
                    let found = || {
                        self.focus == Some(Target::Row(row.id))
                            || self.dragging == Some(row.id)
                            || row.name.to_lowercase().contains(&query)
                            || row.about.to_lowercase().contains(&query)
                    };
                    // An attached row goes with the one before it.
                    if !row.attached {
                        shown = if query.is_empty() {
                            !row.folded
                        } else {
                            found()
                        };
                    }
                    if shown {
                        let beside = row.slot.is_some_and(|(i, _)| i > 0);
                        indices.push((rows.len(), beside, row.h()));
                        rows.push(row);
                    }
                }
                if indices.is_empty() {
                    continue;
                }
                if !std::mem::replace(&mut titled, true) {
                    lines.page(sheet.id);
                }
                lines.group(sheet.id, group.name, indices);
            }
        }
        let (lines, content) = lines.finish();
        View {
            cols,
            pages,
            rows,
            lines,
            content,
        }
    }
    /// Whether the page list's `page` has anything to show.
    fn has(&self, page: S::Page, view: &View<S::Page, S::Row>) -> bool {
        self.query().is_empty() || view.lines.iter().any(|l| l.page == page)
    }
    /// Whether the screen has a page list: two pages or more in it.
    fn has_list(view: &View<S::Page, S::Row>) -> bool {
        view.pages.iter().filter(|p| p.listed).count() > 1
    }
    /// The page the page list lights: the one the plate shows or, for a page out of the list, the
    /// one its link was followed from.
    fn lit(&self, view: &View<S::Page, S::Row>) -> Option<S::Page> {
        let listed = |page| view.pages.iter().any(|p| p.id == page && p.listed);
        let current = self.current(view)?;
        if listed(current) {
            return Some(current);
        }
        self.path.iter().rev().copied().find(|&page| listed(page))
    }
    /// The page list laid out: its pages one under another while they fit, each section under
    /// its line; past that, the last section collapses into one row, `‹ Name ›` with a pip per
    /// page, rather than leaving some out. Without the atlas, the font that lays the row out, it
    /// doesn't collapse.
    fn page_list(
        &self,
        view: &View<S::Page, S::Row>,
        atlas: Option<&HudAtlas>,
    ) -> PageList<S::Page> {
        if !Self::has_list(view) {
            return PageList::default();
        }
        let cols = &view.cols;
        let listed: Vec<&PageOf<S::Page>> = view.pages.iter().filter(|p| p.listed).collect();
        let headings = listed.iter().filter(|p| p.heading.is_some()).count();
        let section = listed
            .iter()
            .rposition(|p| p.heading.is_some())
            .unwrap_or(0);
        let room = cols.page_room(self.screen.undoes() || self.pending);
        let collapse = atlas.filter(|_| listed.len() + headings > room);
        let mut list = PageList {
            lit: self.lit(view),
            ..PageList::default()
        };
        for (i, page) in listed.iter().enumerate() {
            if let Some(text) = &page.heading {
                list.headings.push((text.clone(), cols.page(list.used)));
                list.used += 1;
            }
            if collapse.is_some() && i >= section {
                break;
            }
            list.places.push((page.id, cols.page(list.used), Part::Tab));
            list.used += 1;
        }
        let Some(atlas) = collapse else {
            return list;
        };
        let pages: Vec<S::Page> = listed[section..].iter().map(|p| p.id).collect();
        let mut names: Vec<String> = listed[section..].iter().map(|p| p.name.clone()).collect();
        let shown = pages.iter().position(|&p| Some(p) == list.lit).unwrap_or(0);
        let row = cols.page(list.used);
        list.used += 1;
        let room = row[2] - 2.0 * tabs::collapsed_inset(atlas);
        if let Cow::Owned(short) = fit_tab(atlas, &names[shown], room) {
            names[shown] = short;
        }
        let mut strip = tabs::collapsed(atlas, &names, shown, row);
        // While searching, the arrows skip the pages with no matches.
        let prev = pages[..shown].iter().rev().find(|&&p| self.has(p, view));
        let next = pages[shown + 1..].iter().find(|&&p| self.has(p, view));
        (strip.has_prev, strip.has_next) = (prev.is_some(), next.is_some());
        let [x, y, w, h] = row;
        let [nx, _, nw, _] = strip.label_area;
        // Either side of the name, as far as the row's ends, the page before and the one after.
        if let Some(&prev) = prev {
            list.places.push((prev, [x, y, nx - x, h], Part::Prev));
        }
        list.places
            .push((pages[shown], [nx, y, nw, h], Part::Shown));
        if let Some(&next) = next {
            let after = nx + nw;
            list.places
                .push((next, [after, y, x + w - after, h], Part::Next));
        }
        list.strip = Some((strip, pages[shown]));
        list
    }
    /// The page list as drawn, else laid out without collapsing (nothing drawn yet).
    fn places(&self, view: &View<S::Page, S::Row>) -> PageList<S::Page> {
        (self.drawn.clone()).unwrap_or_else(|| self.page_list(view, None))
    }
    fn tab_tween() -> crate::hud_kit::motion::Tween {
        let m = crate::menu_style::get().motion;
        crate::hud_kit::motion::Tween::new(std::time::Duration::from_millis(m.ms), m.curve)
    }
    /// Tracks tab changes and returns the sliding highlight rect (snapped to GUI px) while in flight.
    fn update_tab_slide(
        &mut self,
        list: &PageList<S::Page>,
        clock: crate::hud_kit::motion::Clock,
    ) -> Option<[f32; 4]> {
        if style::vanilla_surfaces() || list.strip.is_some() {
            self.tab_slide = None;
            self.lit_tab = None;
            return None;
        }
        let current = list.lit.and_then(|lit| {
            list.places
                .iter()
                .find(|&&(p, _, part)| p == lit && part == Part::Tab)
                .map(|&(p, rect, _)| (p, rect))
        });
        let Some((lit, rect)) = current else {
            self.tab_slide = None;
            self.lit_tab = None;
            return None;
        };
        let tween = Self::tab_tween();
        if let Some((prev_lit, prev_y)) = self.lit_tab {
            if prev_lit != lit {
                let start_y = self.tab_slide.map_or(prev_y, |(from_y, to_y, at)| {
                    tween.lerp(clock, at, from_y, to_y)
                });
                if (start_y - rect[1]).abs() > 0.5 && !clock.still {
                    self.tab_slide = Some((start_y, rect[1], clock.now));
                } else {
                    self.tab_slide = None;
                }
            } else if (prev_y - rect[1]).abs() > 0.5 {
                self.tab_slide = None;
            }
        }
        self.lit_tab = Some((lit, rect[1]));
        let (from_y, to_y, at) = self.tab_slide?;
        if tween.done(clock, at) {
            self.tab_slide = None;
            return None;
        }
        let y = tween.lerp(clock, at, from_y, to_y).round();
        Some([rect[0], y, rect[2], rect[3]])
    }
    /// The page list: each section's line, the collapsed row and each place to pick a page.
    fn draw_pages(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        view: &View<S::Page, S::Row>,
        list: &PageList<S::Page>,
        cursor: (f32, f32),
        clock: crate::hud_kit::motion::Clock,
    ) {
        for (text, rect) in &list.headings {
            heading(batch, atlas, text, *rect);
        }
        let sliding = self.update_tab_slide(list, clock);
        if let Some(slide_rect) = sliding {
            style::open_page(batch, atlas, slide_rect);
        }
        if let Some((strip, shown)) = &list.strip {
            // The row's page is open: lit as the list's open page is.
            if list.lit == Some(*shown) {
                style::open_page(batch, atlas, strip.area);
            }
            tabs::draw(batch, atlas, strip);
        }
        let draw_open_bg = sliding.is_none();
        for &(page, rect, part) in &list.places {
            let flags = (
                self.has(page, view),
                list.lit == Some(page),
                self.shows_focus(Target::Page(page)),
            );
            let name = match part {
                Part::Prev => lang::get(PREVIOUS_PAGE),
                Part::Next => lang::get(NEXT_PAGE),
                Part::Tab | Part::Shown => view.page_name(page),
            };
            match (part, &list.strip) {
                (Part::Tab, _) => page_tab(batch, atlas, rect, &name, flags, cursor, draw_open_bg),
                // The shown page's ring goes round the whole row, as a listed page's does.
                (Part::Shown, Some((strip, _))) => {
                    strip_place(batch, atlas, (rect, strip.area), &name, flags, cursor)
                }
                _ => strip_place(batch, atlas, (rect, rect), &name, flags, cursor),
            }
        }
    }
    /// The foot's buttons: Undo while there is something to undo and Apply while changes wait for
    /// it, side by side over Done.
    fn foot(&self, cols: &Columns) -> Vec<(Target<S::Page, S::Row>, [f32; 4])> {
        let shown = [(self.changed, Target::Undo), (self.pending, Target::Apply)];
        let over: Vec<_> = shown.into_iter().filter(|s| s.0).map(|s| s.1).collect();
        let [x, y, w, h] = cols.button(1);
        let n = over.len().max(1) as f32;
        let each = ((w - FOOT_GAP * (n - 1.0)) / n).floor();
        let mut foot: Vec<_> = (over.into_iter().enumerate())
            .map(|(i, t)| (t, [x + i as f32 * (each + FOOT_GAP), y, each, h]))
            .collect();
        foot.push((Target::Done, cols.button(0)));
        foot
    }
    /// The page the plate shows: the open one or, while searching, the one picked, else the
    /// topmost line's.
    fn current(&self, view: &View<S::Page, S::Row>) -> Option<S::Page> {
        if self.query().is_empty() {
            // A page that went (a screen whose pages are the player's) leaves the first.
            let open = self
                .page
                .filter(|page| view.pages.iter().any(|p| p.id == *page));
            return open.or(view.pages.first().map(|p| p.id));
        }
        self.picked.or_else(|| {
            let line = view.lines.iter().find(|l| l.y + l.h() > self.scroll.amount);
            line.map(|l| l.page)
        })
    }
    /// Pick `page`: the plate shows it alone or, while searching, scrolls to its matches.
    fn pick(&mut self, page: S::Page, view: &View<S::Page, S::Row>) {
        self.page = Some(page);
        self.path.clear();
        self.scroll.amount = 0.0;
        if self.query().is_empty() {
            return;
        }
        if let Some(line) = view.lines.iter().find(|l| l.page == page) {
            self.scroll.amount = line.y;
            let cols = &view.cols;
            self.scroll.clamp(cols.top, cols.bottom, view.content);
            self.picked = Some(page);
        }
    }
    /// Each row with where it is now.
    fn placed<'a>(
        &self,
        view: &'a View<S::Page, S::Row>,
    ) -> impl Iterator<Item = (&'a Row<S::Row>, f32)> + use<'a, S> {
        let (top, scroll) = (view.cols.top, self.scroll.amount);
        let lines = view.lines.iter();
        lines.filter_map(move |l| Some((&view.rows[l.setting?], top + l.y - scroll)))
    }
    /// The row under the pointer, inside the list's view, and where it is.
    fn row_at<'a>(
        &self,
        view: &'a View<S::Page, S::Row>,
        (x, y): (f32, f32),
    ) -> Option<(&'a Row<S::Row>, f32)> {
        let cols = &view.cols;
        if y < cols.top || y >= cols.bottom {
            return None;
        }
        let mut placed = self.placed(view);
        placed.find(|&(row, ry)| {
            // Find an ordinary binding's reset button with the row that owns it.
            let [rx, ry, rw, _] = row
                .slot
                .map_or_else(|| cols.row(ry), |slot| slot_rect(row, cols, ry, slot));
            let rh = row.h();
            ui::hovered((x, y), rx, ry, rw, rh)
        })
    }
    /// Press `row`, or (`stepped`) Left or Right on it: `track` is where on its slider's track
    /// (`None` from the keyboard, or off it).
    fn activate(
        &mut self,
        s: &mut Settings,
        row: &Row<S::Row>,
        back: bool,
        track: Option<f32>,
        stepped: bool,
    ) -> Vec<Output> {
        if let Some(page) = self.screen.link(row.id) {
            return self.follow(row.id, page);
        }
        match row.value {
            Value::Note | Value::Read(_) | Value::Field { .. } => Vec::new(),
            // The shell, not the screen, starts the wait.
            Value::Binding(ref binding) => {
                self.can_change_value = false;
                let outputs = vec![CLICK, Output::Bind(binding.capture)];
                self.did(&outputs);
                outputs
            }
            Value::Slider {
                position: current, ..
            } => {
                self.can_change_value = true;
                let Some(position) = track else {
                    return Vec::new();
                };
                self.dragging = Some(row.id);
                let target = if self.touch_relative_drag {
                    self.touch_grab = Some(position - current);
                    current
                } else {
                    self.touch_grab = None;
                    position
                };
                self.screen.slide(s, row.id, target);
                self.did(&[DRAGGED]);
                vec![DRAGGED]
            }
            _ => {
                self.can_change_value = false;
                let mut outputs = vec![CLICK];
                let chosen = matches!(row.value, Value::Choice(_)) && !stepped && !back;
                match chosen.then(|| self.screen.choose(s, row.id)).flatten() {
                    Some(opened) => outputs.extend(opened),
                    None => outputs.extend(self.screen.press(s, row.id, back)),
                }
                if let Value::Colour { open: false, .. } = row.value {
                    self.unfold = Some(row.id);
                }
                self.did(&outputs);
                outputs
            }
        }
    }
    /// Starts typing over `row`'s colour code, `text`.
    fn enter(&mut self, row: S::Row, text: &str) {
        self.can_change_value = false;
        let mut edit = entry_box(text);
        // All of it chosen: typing or pasting replaces it.
        edit.key(winit::keyboard::KeyCode::Home, false, false);
        edit.move_cursor_to_end(true);
        edit.focused = true;
        let typed = false;
        self.entry = Some(Entry { row, edit, typed });
    }
    /// Scrolls `row`'s attached rows into view, as far as `row` itself stays in it.
    fn show_attached(&mut self, view: &View<S::Page, S::Row>, row: S::Row) {
        let cols = &view.cols;
        let placed: Vec<_> = self.placed(view).collect();
        let Some(first) = placed.iter().position(|(r, _)| r.id == row) else {
            return;
        };
        let parts = placed[first + 1..].iter().take_while(|(r, _)| r.attached);
        let top = placed[first].1;
        let end = parts.last().map_or(top, |(r, y)| y + r.h());
        let down = (end - cols.bottom).max(0.0).min((top - cols.top).max(0.0));
        self.scroll.amount += down;
        self.scroll.clamp(cols.top, cols.bottom, view.content);
    }
    /// What Tab steps through, in order, with where each is on screen (`reach`).
    fn focusables(
        &self,
        view: &View<S::Page, S::Row>,
        near: bool,
    ) -> Vec<(Target<S::Page, S::Row>, [f32; 4])> {
        let cols = &view.cols;
        let mut out = vec![(Target::Search, cols.search())];
        for (page, rect, _) in self.places(view).places {
            if self.has(page, view) {
                out.push((Target::Page(page), rect));
            }
        }
        let rows: Vec<(&Row<S::Row>, f32, bool)> = self
            .placed(view)
            .filter(|(row, _)| !matches!(row.value, Value::Field { .. }))
            .map(|(row, y)| (row, y, row.live))
            .collect();
        for &(row, y, live) in &rows[reach(&rows, cols, near)] {
            if !live {
                continue;
            }
            out.push((Target::Row(row.id), target_rect(row, cols, y)));
            // Its reset, right of it, only while it would do something.
            if row.resets()
                && let Some(reset) = reset_of(row, cols, y)
            {
                out.push((Target::Reset(row.id), reset));
            }
        }
        out.extend(self.foot(cols));
        out
    }
    /// Where Down from the search field goes on a screen with no page list, whose foot is under the
    /// field instead: the first row to use that is all in view.
    fn first_row(
        &self,
        view: &View<S::Page, S::Row>,
    ) -> Option<(Target<S::Page, S::Row>, [f32; 4])> {
        if Self::has_list(view) {
            return None;
        }
        let cols = &view.cols;
        let mut placed = self.placed(view);
        let first = placed.find(|&(row, y)| {
            row.live && row.value != Value::Note && y >= cols.top && y + style::ROW <= cols.bottom
        });
        first.map(|(row, y)| (Target::Row(row.id), cols.row(y)))
    }
    /// Focus `target`, scrolling its row into the list's view.
    fn focus_on(
        &mut self,
        (target, rect): (Target<S::Page, S::Row>, [f32; 4]),
        view: &View<S::Page, S::Row>,
    ) {
        self.focus = Some(target);
        let row = |id| view.rows.iter().find(|r| r.id == id);
        self.can_change_value = matches!(target, Target::Row(id)
            if row(id).is_some_and(|r| matches!(r.value, Value::Slider { .. })));
        if matches!(target, Target::Row(_) | Target::Reset(_)) {
            scroll_into_view(&mut self.scroll, rect, &view.cols, view.content);
            self.picked = None;
        }
    }
    /// A row's reset: the binding goes back to its default and, as the reset goes away
    /// with it, the focus to its row.
    fn reset(&mut self, s: &mut Settings, row: S::Row) -> Vec<Output> {
        let mut outputs = vec![CLICK];
        outputs.extend(self.screen.reset(s, row));
        self.did(&outputs);
        self.focus = Some(Target::Row(row));
        outputs
    }
    /// The row the shell's own focus is on.
    pub(crate) fn focused_row(&self) -> Option<S::Row> {
        match self.focus {
            Some(Target::Row(row)) => Some(row),
            _ => None,
        }
    }
    /// The search changed: the list starts over at its top.
    fn searched(&mut self) {
        self.scroll.amount = 0.0;
        self.picked = None;
    }
    /// What the strip and the narrator say about `row`: a binding's wait, its missing button or
    /// its shared one, else what the row does. A row's own `chosen` outranks the binding's note
    /// except while it waits, so a binding can say why it has no button (the radial opener).
    fn strip_text(&self, row: &Row<S::Row>) -> String {
        if let Some(why) = &row.why {
            return why.clone();
        }
        let waits = self.waits(row);
        if let (Some(chosen), false) = (&row.chosen, waits) {
            return chosen.clone();
        }
        let note = row.binding().and_then(|b| b.note(waits));
        note.unwrap_or_else(|| row.described().to_owned())
    }
    /// Whether the host waits on `row`'s binding.
    fn waits(&self, row: &Row<S::Row>) -> bool {
        row.binding()
            .is_some_and(|b| self.waiting == Some(b.capture))
    }
    /// A row of the list at `y`; `pointer`: the cursor, while it is over the list.
    fn draw_row(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        cols: &Columns,
        row: &Row<S::Row>,
        y: f32,
        pointer: Option<(f32, f32)>,
        segments: Option<&[[f32; 4]]>,
    ) {
        if let Some(slot) = row.slot {
            let rect = slot_rect(row, cols, y, slot);
            let over =
                pointer.is_some_and(|at| ui::hovered(at, rect[0], rect[1], rect[2], rect[3]));
            let focused = self.shows_focus(Target::Row(row.id));
            slot_row(batch, atlas, row, rect, (over, focused));
            return;
        }
        if row.value == Value::Note {
            let rect = cols.row(y);
            crate::widgets::record(&row.name, rect, false);
            crate::widgets::narratable(|| crate::widgets::Narratable::text(row.name.clone(), rect));
            let ty = y + ((style::ROW - 8.0) / 2.0).floor();
            let name = Text::literal(style::fit(atlas, &row.name, rect[2] - 2.0 * style::INSET));
            batch.text_styled(
                atlas,
                &name,
                rect[0] + style::INSET,
                ty,
                style::muted(),
                true,
            );
            return;
        }
        if let Value::Field { hue, at } = row.value {
            let rect = field_rect(cols, y);
            crate::widgets::record(&row.name, rect, row.live);
            crate::widgets::widget_cursor(at_rect(pointer, rect), row.live);
            style::colour_field(batch, atlas, rect, hue, at);
            return;
        }
        let over = |[x, y, w, h]: [f32; 4]| pointer.is_some_and(|at| ui::hovered(at, x, y, w, h));
        let hover = over(row_rect(row, cols, y));
        let waits = self.waits(row);
        let value = row
            .value_text()
            .map(|text| if waits { format!("> {text} <") } else { text });
        let label = row.label(value.as_deref());
        let focused = self.shows_focus(Target::Row(row.id));
        // The narrator hears the warning as part of the row's hint, as the strip shows it.
        let hint = match row.warning.as_deref() {
            Some(warning) => format!("{warning} {}", self.strip_text(row)),
            None => self.strip_text(row),
        };
        if let Value::Read(value) = &row.value {
            let view = (label.as_str(), row.name.as_str(), value.as_str());
            read_row(batch, atlas, cols, y, view, (hover, focused), row.tint);
            crate::widgets::last_narratable(|n| n.hint = Some(hint.clone()));
            return;
        }
        if let Some(binding) = row.binding()
            && let Shown::Pad { glyph, .. } = binding.shown
        {
            let view = PadRow {
                label: &label,
                name: &row.name,
                hint: &hint,
                glyph,
                waits,
                shared: !binding.shared.is_empty(),
                reset: binding.reset,
                live: row.live,
                hover: (hover, over(reset_rect(cols, y))),
                focus: (focused, self.shows_focus(Target::Reset(row.id))),
            };
            pad_row(batch, atlas, cols, y, &view);
            return;
        }
        let target = target_rect(row, cols, y);
        let held = self.dragging == Some(row.id);
        let view = RowView {
            agent_id: row.agent_id,
            label: &label,
            name: &row.name,
            value: value.as_deref(),
            switch: match row.value {
                Value::Switch(on) => Some(on),
                _ => None,
            },
            slider: match row.value {
                Value::Slider { position, .. } => Some(position),
                _ => None,
            },
            live: row.live,
            inactive: row.why.is_some(),
            hover,
            focused,
            held,
            key: row.binding().map(|_| waits),
            tag: row.tag.as_deref(),
            target,
            segments: row.segments.as_ref().zip(segments),
            pointer,
            indent: if row.sub { SUB_INDENT } else { 0.0 },
            ramp: row.ramp.as_deref(),
            sample: match row.value {
                Value::Colour { sample, open, .. } => Some((sample, open)),
                _ => None,
            },
        };
        self::row(batch, atlas, cols, y, &view);
        if row.live && matches!(row.value, Value::Choice(_)) {
            crate::widgets::steps_value(target);
        }
        crate::widgets::last_narratable(|n| n.hint = Some(hint.clone()));
        if let Value::Colour { text, .. } = &row.value {
            self.draw_code(batch, atlas, code_rect(cols, y), (row, text), pointer);
        }
        // The choices, each under the row's name and its own, for the widget tree to press.
        if let (Some(segments), Some(rects)) = (&row.segments, segments) {
            for (choice, &rect) in segments.choices.iter().zip(rects) {
                crate::widgets::record(&row.label(Some(&choice.0)), rect, row.live);
            }
        }
    }
    /// A colour's code in its `well`, to type over.
    fn draw_code(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        well: [f32; 4],
        (row, text): (&Row<S::Row>, &str),
        pointer: Option<(f32, f32)>,
    ) {
        style::well(batch, atlas, well);
        let typing = self.entry.as_ref().filter(|entry| entry.row == row.id);
        let mut edit = typing.map_or_else(|| entry_box(text), |entry| entry.edit.clone());
        (edit.x, edit.y) = (well[0] + 5.0, well[1] + ((well[3] - 8.0) / 2.0).floor());
        edit.editable = row.live;
        edit.text_color = style::WHITE;
        edit.text_color_uneditable = style::muted();
        edit.message = row.name.clone();
        edit.frame = Some(well);
        edit.draw_hovered(batch, atlas, None, row.live && at_rect(pointer, well));
        if typing.is_some() {
            style::ring(batch, atlas, well, style::accent());
        }
    }
    /// The strip under the plate: the hovered or focused row's name and what it does; with none,
    /// what the open page holds.
    fn draw_dock(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        view: &View<S::Page, S::Row>,
        described: Option<usize>,
        choice: Option<&str>,
        current: Option<S::Page>,
    ) {
        let cols = &view.cols;
        let [x, y, w, _] = cols.dock;
        let left = x + DOCK_INSET;
        let top = y + DOCK_NAME_Y;
        let row = described.map(|i| &view.rows[i]);
        let why = row.and_then(|row| row.why.as_deref());
        // What the choice under the pointer does, else what the row does.
        let said = row.map(|row| choice.map_or_else(|| self.strip_text(row), str::to_owned));
        let (name, about, warning) = match (row, &said) {
            (Some(row), Some(said)) => (
                row.name.as_str(),
                why.unwrap_or(said),
                row.warning.as_deref(),
            ),
            _ => {
                let Some(page) = view.pages.iter().find(|p| Some(p.id) == current) else {
                    return;
                };
                (
                    page.name.as_str(),
                    page.about.as_str(),
                    page.warning.as_deref(),
                )
            }
        };
        // Its default, at the right of its name.
        let default = row.and_then(|row| row.default.as_ref());
        let default = default.map(|value| lang::tr(DEFAULT, &[value]));
        let default_w = default
            .as_deref()
            .map_or(0.0, |d| atlas.font.width(d) + DOCK_INSET);
        if let Some(default) = default {
            let at = x + w - default_w;
            batch.text_styled(
                atlas,
                &Text::literal(default),
                at,
                top,
                style::muted(),
                true,
            );
        }
        match row.and_then(|row| row.cost) {
            // Its cost in its colour, after a square of it.
            Some(cost) => {
                let line = format!("{name} · {}", lang::get(cost.label()));
                let line = style::fit(atlas, &line, w - COST_LINE_SLACK - default_w);
                let line = Text::literal(line).with_color(cost.rgb());
                let square = [left, y + COST_SQUARE_Y, COST_SQUARE, COST_SQUARE];
                style::fill(batch, atlas, square, style::cost_color(cost));
                let after = left + COST_NAME_X;
                batch.text_styled(atlas, &line, after, top, style::WHITE, true);
            }
            None => {
                let name = Text::literal(name.to_owned());
                batch.text_styled(atlas, &name, left, top, style::WHITE, true);
            }
        }
        // Labelled for the widget tree: what the strip says is what a test or an agent reads.
        // The warning is part of it, even though it is drawn on a line of its own.
        let recorded = match warning {
            Some(warning) => format!("{warning} {about}"),
            None => about.to_owned(),
        };
        crate::widgets::record(&recorded, cols.dock, false);
        let color = if why.is_some() {
            style::muted()
        } else {
            style::GREY
        };
        dock_note(batch, atlas, cols, about.to_owned(), warning, color);
    }
}
impl<S: Screen + Default> Hosted for Shell<S> {
    fn open(&mut self) {
        *self = Self::default();
    }
    fn discard_draw(&mut self) {
        self.frame_draw = None;
    }
    fn draw_background(
        &mut self,
        s: &Settings,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        in_world: bool,
        waiting: Option<Capture>,
    ) {
        self.frame_draw = None;
        self.waiting = waiting;
        self.keep(s);
        let size = (batch.width, batch.height);
        let opened = self.focus_next.take();
        if let Some(row) = opened {
            let view = self.view(s, size);
            let target = self
                .focusables(&view, false)
                .into_iter()
                .find(|(target, _)| *target == Target::Row(row));
            if let Some(target) = target {
                self.keyed = true;
                self.focus_on(target, &view);
            }
        }
        let view = self.view(s, size);
        if let Some(row) = self.unfold.take() {
            self.show_attached(&view, row);
        }
        // Where it is now the list has scrolled to it.
        if let Some(row) = opened {
            self.focus_opened = self
                .focusables(&view, false)
                .into_iter()
                .find(|(target, _)| *target == Target::Row(row))
                .map(|(_, rect)| (row, rect));
        }
        let cols = view.cols;
        backdrop(batch, atlas, in_world);
        style::sheet(batch, atlas, cols.plate);
        style::sheet(batch, atlas, cols.dock);
        self.frame_draw = Some(view);
    }
    fn draw_contents(&mut self, batch: &mut HudBatch, atlas: &HudAtlas, cursor: (f32, f32)) {
        let view = self
            .frame_draw
            .take()
            .expect("shell background before contents");
        let cols = view.cols;
        let current = self.current(&view);
        self::mark(batch, atlas, &cols, &lang::get(self.screen.title()));
        let pages = self.page_list(&view, Some(atlas));
        let clock = crate::hud_kit::motion::Clock::new(
            std::time::Instant::now(),
            crate::random_source::still(),
        );
        self.draw_pages(batch, atlas, &view, &pages, cursor, clock);
        side_lines(batch, atlas, &cols, pages.used, &self.screen.side());
        self.drawn = Some(pages);
        let focused = self.focus == Some(Target::Search);
        search_field(&mut self.search, batch, atlas, &cols, cursor, focused);
        let query = self.search.value.trim();
        let heading = if query.is_empty() {
            current.map(|page| view.page_name(page)).unwrap_or_default()
        } else {
            lang::get("Results for \"%s\"").replace("%s", query)
        };
        self::plate(batch, atlas, &cols, &heading);
        let over_list = cursor.1 >= cols.top && cursor.1 < cols.bottom;
        let mut described = None;
        let mut waiting = None;
        let mut choice = None;
        let mut drawn_segments = Vec::new();
        self::list(
            batch,
            atlas,
            &cols,
            &view.lines,
            self.scroll.amount,
            |page| view.page_name(page),
            |batch, i, y| {
                let row = &view.rows[i];
                let [rx, ry, rw, rh] = row_rect(row, &cols, y);
                let hover = over_list && ui::hovered(cursor, rx, ry, rw, rh);
                let focused = self.shows_focus(Target::Row(row.id))
                    || self.shows_focus(Target::Reset(row.id));
                // A wait is what the strip says; then the pointer's row wins over the keyboard's.
                if self.waits(row) {
                    waiting = Some(i);
                }
                if hover || self.dragging == Some(row.id) || (focused && described.is_none()) {
                    described = Some(i);
                }
                let pointer = over_list.then_some(cursor);
                let rects = segment_rects(row, atlas, &cols, y);
                if let (Some(segments), Some(rects)) = (&row.segments, &rects) {
                    let mut choices = segments.choices.iter().zip(rects);
                    choice = choices
                        .find(|&(_, &r)| row.live && at_rect(pointer, r))
                        .map(|(c, _)| c.1.clone());
                }
                self.draw_row(batch, atlas, &cols, row, y, pointer, rects.as_deref());
                drawn_segments.extend(rects.map(|rects| (row.id, rects)));
            },
        );
        self.drawn_segments = drawn_segments;
        scroller(batch, atlas, &cols, view.content, self.scroll.amount);
        if let Some((_, row)) = self.first_row(&view) {
            crate::widgets::focus_link(cols.search(), true, row);
        }
        let choice = choice.as_deref().filter(|_| waiting.is_none());
        self.draw_dock(batch, atlas, &view, waiting.or(described), choice, current);
        // Undo and Apply, over Done, only once there is something for them to do. A controller's
        // X presses Apply where there is one, else Undo.
        for (target, rect) in self.foot(&cols) {
            use crate::widgets::Action as Declared;
            let (label, declared, primary) = match target {
                Target::Undo => (UNDO, (!self.pending).then_some(Declared::Apply), false),
                Target::Apply => (APPLY, Some(Declared::Apply), true),
                _ => (DONE, Some(Declared::Done), true),
            };
            let label = Text::literal(lang::get(label));
            let flags = (self.shows_focus(target), primary);
            let room = match declared {
                Some(declared) => {
                    crate::widgets::declare_action(declared, rect, true);
                    crate::widgets::action_glyph_room()
                }
                None => 0.0,
            };
            foot_button(batch, atlas, rect, &label, cursor, flags, room);
        }
    }
    fn click(
        &mut self,
        s: &mut Settings,
        (x, y): (f32, f32),
        size: (f32, f32),
        drag: bool,
        right: bool,
        shift: bool,
    ) -> Vec<Output> {
        self.keep(s);
        // A click of its own: the focus a page opened on is the mouse's now.
        if !drag {
            self.focus_opened = None;
        }
        let view = self.view(s, size);
        let cols = view.cols;
        let at = |[rx, ry, rw, rh]: [f32; 4]| ui::hovered((x, y), rx, ry, rw, rh);
        if !drag {
            self.keyed = false;
            // A press anywhere ends typing; one on a colour's code starts it.
            self.entry = None;
        }
        if drag {
            if self.scroll.held() && !cols.scrolls() {
                self.scroll.release();
            }
            if self.scroll.held() {
                self.picked = None;
                self.scroll.drag(y, cols.top, cols.bottom, view.content);
                return Vec::new();
            }
            if let Some(row) = self.dragging {
                let field = self.placed(&view).find(|(r, _)| r.id == row);
                if let Some((_, row_y)) =
                    field.filter(|(r, _)| matches!(r.value, Value::Field { .. }))
                {
                    let at = field_at(field_rect(&cols, row_y), (x, y));
                    self.screen.slide_field(s, row, at);
                    self.did(&[DRAGGED]);
                    return vec![DRAGGED];
                }
                let mut position = cols.slider_at(x);
                if self.touch_relative_drag {
                    position = (position - self.touch_grab.unwrap_or(0.0)).clamp(0.0, 1.0);
                }
                self.screen.slide(s, row, position);
                self.did(&[DRAGGED]);
                return vec![DRAGGED];
            }
            return Vec::new();
        }
        // The right button presses nothing, as on vanilla's `CycleButton`.
        if right {
            return Vec::new();
        }
        if cols.scrolls()
            && self
                .scroll
                .press((x, y), cols.bar_x(), cols.top, cols.bottom, view.content)
        {
            return Vec::new();
        }
        if at(cols.search()) {
            if !self.search.value.is_empty() && at(cols.clear()) {
                self.search.set_value("");
                self.searched();
                return vec![CLICK];
            }
            self.focus = Some(Target::Search);
            self.search.reset_blink();
            self.search.move_cursor_to_end(false);
            return Vec::new();
        }
        if self.focus == Some(Target::Search) {
            self.focus = None;
        }
        for (target, rect) in self.foot(&cols) {
            if !at(rect) {
                continue;
            }
            return match target {
                // Undo goes away with the change it undid, and Apply with the changes it applied.
                Target::Undo => {
                    self.focus = None;
                    self.undo(s)
                }
                Target::Apply => {
                    self.focus = None;
                    self.apply(s)
                }
                _ => {
                    self.focus = Some(Target::Done);
                    vec![CLICK, Output::Done]
                }
            };
        }
        for (page, rect, _) in self.places(&view).places {
            if at(rect) && self.has(page, &view) {
                self.focus = Some(Target::Page(page));
                self.pick(page, &view);
                return vec![CLICK];
            }
        }
        let Some((row, row_y)) = self.row_at(&view, (x, y)).filter(|(row, _)| row.live) else {
            return Vec::new();
        };
        if let Value::Field { .. } = row.value {
            let rect = field_rect(&cols, row_y);
            if !at(rect) {
                return Vec::new();
            }
            self.dragging = Some(row.id);
            self.screen.slide_field(s, row.id, field_at(rect, (x, y)));
            self.did(&[DRAGGED]);
            return vec![DRAGGED];
        }
        self.focus = Some(Target::Row(row.id));
        if row.resets() && reset_of(row, &cols, row_y).is_some_and(at) {
            return self.reset(s, row.id);
        }
        // A choice of the row's own; its value shown after them ("Custom") does nothing.
        let drawn = self.drawn_segments.iter().find(|(id, _)| *id == row.id);
        if let Some(segments) = &row.segments
            && let Some(index) = drawn.and_then(|(_, rects)| rects.iter().position(|&r| at(r)))
        {
            if index >= segments.choices.len() {
                return Vec::new();
            }
            let mut outputs = vec![CLICK];
            outputs.extend(self.screen.pick(s, row.id, index));
            self.did(&outputs);
            return outputs;
        }
        if let Value::Colour { text, .. } = &row.value
            && at(code_rect(&cols, row_y))
        {
            self.enter(row.id, text);
            return vec![CLICK];
        }
        // A press on the track sets the value there; on the name, only focuses.
        let track = cols.on_slider(x).then(|| cols.slider_at(x));
        self.activate(s, row, shift, track, self.clicks_step)
    }
    fn opened_focus(&self) -> Option<[f32; 4]> {
        self.focus_opened.map(|(_, rect)| rect)
    }
    fn clear_opened_focus(&mut self) {
        self.focus_opened = None;
    }
    fn clicks_step(&mut self, on: bool) {
        self.clicks_step = on;
    }
    fn touch_relative_drag(&mut self, on: bool) {
        self.touch_relative_drag = on;
    }
    fn release(&mut self) -> Option<Vec<Output>> {
        self.scroll.release();
        self.touch_grab = None;
        self.dragging.take()?;
        Some(self.screen.slider_released())
    }
    fn reveal(&mut self, s: &Settings, size: (f32, f32), [x, y, w, h]: [f32; 4]) -> Option<f32> {
        let view = self.view(s, size);
        let cols = &view.cols;
        let middle = (x + w / 2.0, y + h / 2.0);
        let (_, row_y) = self.placed(&view).find(|&(_, ry)| {
            let [rx, ry, rw, rh] = cols.row(ry);
            ui::hovered(middle, rx, ry, rw, rh)
        })?;
        let before = self.scroll.amount;
        scroll_into_view(&mut self.scroll, cols.row(row_y), cols, view.content);
        let moved = before - self.scroll.amount;
        (moved != 0.0).then(|| {
            self.picked = None;
            moved
        })
    }
    fn wheel(
        &mut self,
        s: &mut Settings,
        size: (f32, f32),
        at: (f32, f32),
        amount: f32,
    ) -> Vec<Output> {
        if amount != 0.0 && s.extras.wheel_cycles_settings {
            let view = self.view(s, size);
            if let Some((row, _)) = self.row_at(&view, at).filter(|(row, _)| row.live)
                && let Some(outputs) = self.screen.wheel_step(s, row.id, amount > 0.0)
            {
                self.did(&outputs);
                return outputs;
            }
        }
        self.scroll(s, size, amount);
        Vec::new()
    }
    fn scroll(&mut self, s: &Settings, size: (f32, f32), amount: f32) {
        let view = self.view(s, size);
        let cols = &view.cols;
        self.picked = None;
        self.scroll
            .wheel(amount, SCROLL_RATE, cols.top, cols.bottom, view.content);
    }
    fn key(
        &mut self,
        s: &mut Settings,
        key: winit::keyboard::KeyCode,
        text: Option<&str>,
        shift: bool,
        size: (f32, f32),
    ) -> Vec<Output> {
        use winit::keyboard::KeyCode as K;
        self.keep(s);
        if let Some(entry) = &mut self.entry {
            match key {
                // Ends typing, and only that.
                K::Escape | K::Enter | K::NumpadEnter => {
                    self.entry = None;
                    return Vec::new();
                }
                K::Tab | K::ArrowUp | K::ArrowDown => self.entry = None,
                _ => {
                    if entry.edit.key(key, false, shift) {
                        entry.typed = true;
                    } else if let Some(text) = text {
                        let typed: String = text.chars().filter(|c| !c.is_control()).collect();
                        self.type_text(&typed);
                    }
                    return self.take_typed(s);
                }
            }
        }
        if key == K::Escape {
            self.can_change_value = false;
            // Back out of a page a link opened, then out of the screen.
            if let Some(from) = self.path.pop() {
                self.page = Some(from);
                self.scroll.amount = 0.0;
                self.focus = None;
                return Vec::new();
            }
            return vec![Output::Done];
        }
        if self.typing() && !matches!(key, K::Tab | K::ArrowDown | K::Enter | K::NumpadEnter) {
            let before = self.search.value.clone();
            if !self.search.key(key, false, shift)
                && let Some(t) = text
            {
                let typed: String = t.chars().filter(|c| !c.is_control()).collect();
                self.type_text(&typed);
            }
            if self.search.value != before {
                self.searched();
            }
            return Vec::new();
        }
        let view = self.view(s, size);
        let focusables = self.focusables(&view, key != K::Tab);
        let current = self
            .focus
            .and_then(|f| focusables.iter().position(|&(t, _)| t == f));
        if key == K::Tab {
            let next = tab_step(focusables.len(), current, shift);
            self.keyed = true;
            self.focus_on(focusables[next], &view);
            return Vec::new();
        }
        if key == K::ArrowDown
            && self.focus == Some(Target::Search)
            && let Some(first) = self.first_row(&view)
        {
            self.keyed = true;
            self.focus_on(first, &view);
            return Vec::new();
        }
        let focused = view
            .rows
            .iter()
            .find(|r| Some(Target::Row(r.id)) == self.focus);
        if matches!(key, K::ArrowLeft | K::ArrowRight)
            && self.can_change_value
            && let Some(row) = focused
            && row.live
            && let Value::Slider {
                position, steps, ..
            } = row.value
        {
            let width = view.cols.slider().1 + 8.0;
            let next = slider_step(position, steps, width, key == K::ArrowRight);
            self.screen.slide(s, row.id, next);
            self.did(&[DRAGGED]);
            let mut outputs = vec![DRAGGED];
            outputs.extend(self.screen.slider_released());
            return outputs;
        }
        // A choice's `<` `>`: Left steps it back and Right on, as a Shift press and a press.
        if matches!(key, K::ArrowLeft | K::ArrowRight)
            && let Some(row) = focused
            && row.live
            && matches!(row.value, Value::Choice(_))
        {
            return self.activate(s, row, key == K::ArrowLeft, None, true);
        }
        if matches!(
            key,
            K::ArrowUp | K::ArrowDown | K::ArrowLeft | K::ArrowRight
        ) {
            let is_row = |t| matches!(t, Target::Row(_));
            if let Some(next) = arrow_step(&focusables, current, key, &view.cols, is_row) {
                self.keyed = true;
                self.focus_on(focusables[next], &view);
                self.can_change_value = false;
            }
            return Vec::new();
        }
        // Typing a code's first character on a focused colour starts it.
        if let Some(row) = focused
            && row.live
            && let Value::Colour { text: code, .. } = &row.value
            && let Some(typed) = text
            && typed.chars().all(|c| c == '#' || c.is_ascii_hexdigit())
            && !typed.is_empty()
        {
            self.enter(row.id, code);
            self.type_text(typed);
            return self.take_typed(s);
        }
        if !matches!(key, K::Space | K::Enter | K::NumpadEnter) {
            return Vec::new();
        }
        match self.focus {
            Some(Target::Page(page)) => {
                self.pick(page, &view);
                vec![CLICK]
            }
            Some(Target::Row(_)) => match focused {
                // A row greyed out while focused does nothing.
                Some(row) if !row.live => Vec::new(),
                Some(Row {
                    value: Value::Slider { .. },
                    ..
                }) => {
                    self.can_change_value = !self.can_change_value;
                    Vec::new()
                }
                Some(row) => self.activate(s, row, shift, None, false),
                None => Vec::new(),
            },
            Some(Target::Reset(row)) => self.reset(s, row),
            Some(Target::Undo) => {
                // Undo goes away with the change it undid: Done has the focus.
                self.focus = Some(Target::Done);
                self.undo(s)
            }
            Some(Target::Apply) => {
                self.focus = Some(Target::Done);
                self.apply(s)
            }
            Some(Target::Done) => vec![CLICK, Output::Done],
            Some(Target::Search) | None => Vec::new(),
        }
    }
    fn typing(&self) -> bool {
        self.entry.is_some() || self.focus == Some(Target::Search)
    }
    fn blur_search(&mut self) {
        self.entry = None;
        if self.typing() {
            self.focus = None;
        }
    }
    fn take_typed(&mut self, s: &mut Settings) -> Vec<Output> {
        let Some(entry) = self.entry.as_mut().filter(|entry| entry.typed) else {
            return Vec::new();
        };
        entry.typed = false;
        let outputs = self.screen.entered(s, entry.row, &entry.edit.value);
        self.did(&outputs);
        outputs
    }
    fn type_text(&mut self, text: &str) {
        if let Some(entry) = &mut self.entry {
            entry.edit.insert_text(text);
            entry.typed = true;
        } else if !text.is_empty() {
            self.search.insert_text(text);
            self.searched();
        }
    }
    fn shortcut(
        &mut self,
        shortcut: crate::clipboard::EditShortcut,
        clipboard: &mut dyn crate::clipboard::Clipboard,
    ) -> bool {
        if !self.typing() {
            return false;
        }
        if let Some(entry) = &mut self.entry {
            entry.typed |= entry.edit.shortcut(shortcut, clipboard);
            return true;
        }
        let before = self.search.value.clone();
        self.search.shortcut(shortcut, clipboard);
        if self.search.value != before {
            self.searched();
        }
        // Whatever it did: the key is the field's, not something to type.
        true
    }
}

#[cfg(test)]
impl<S: Screen> Shell<S> {
    /// A point on `row`'s colour code, scrolled into view.
    pub(crate) fn code_at(&mut self, s: &Settings, size: (f32, f32), row: S::Row) -> (f32, f32) {
        self.point_at(s, size, row);
        let view = self.view(s, size);
        let y = self.placed(&view).find(|(r, _)| r.id == row).unwrap().1;
        let [x, y, w, h] = code_rect(&view.cols, y);
        (x + w / 2.0, y + h / 2.0)
    }
    /// A point on `row`, scrolled into view.
    pub(crate) fn point_at(&mut self, s: &Settings, size: (f32, f32), row: S::Row) -> (f32, f32) {
        let view = self.view(s, size);
        let place = |shell: &Self, view| {
            let mut placed = shell.placed(view);
            placed.find(|(r, _)| r.id == row).map(|(_, y)| y).unwrap()
        };
        let rect = view.cols.row(place(self, &view));
        scroll_into_view(&mut self.scroll, rect, &view.cols, view.content);
        (
            view.cols.list_x + 4.0,
            place(self, &view) + style::ROW / 2.0,
        )
    }
    pub(crate) fn scroll_amount(&self) -> f32 {
        self.scroll.amount
    }
    /// What the shell's own focus is on.
    pub(crate) fn focused(&self) -> Option<Target<S::Page, S::Row>> {
        self.focus
    }
    /// Put the focus there, as a key would.
    pub(crate) fn set_focus(&mut self, focus: Option<Target<S::Page, S::Row>>) {
        self.focus = focus;
        self.keyed = true;
    }
    /// Left and Right move the focused slider.
    pub(crate) fn changes_value(&self) -> bool {
        self.can_change_value
    }
    /// Undo shows: the screen changed something since it opened.
    pub(crate) fn changed(&self) -> bool {
        self.changed
    }
    /// The scrollbar is held.
    pub(crate) fn scroller_held(&self) -> bool {
        self.scroll.held()
    }
    /// What the search field holds now, set as typing would.
    pub(crate) fn set_search(&mut self, text: &str) {
        self.search.set_value(text);
        self.searched();
    }
    /// The page shown while nothing is searched, as opened or picked.
    pub(crate) fn open_page(&self) -> Option<S::Page> {
        self.page
    }
    /// The list's lines, in order, and its content's height.
    pub(crate) fn lines_at(
        &mut self,
        s: &Settings,
        size: (f32, f32),
    ) -> (Vec<Line<S::Page, usize>>, f32) {
        let view = self.view(s, size);
        (view.lines.clone(), view.content)
    }
    /// Each row of the list, in order, with its page.
    pub(crate) fn listed(&mut self, s: &Settings, size: (f32, f32)) -> Vec<(S::Page, S::Row)> {
        let view = self.view(s, size);
        let lines = view.lines.iter();
        lines
            .filter_map(|l| Some((l.page, view.rows[l.setting?].id)))
            .collect()
    }
    /// The page the plate is headed with.
    pub(crate) fn current_page(&mut self, s: &Settings, size: (f32, f32)) -> Option<S::Page> {
        let view = self.view(s, size);
        self.current(&view)
    }
    /// Whether `row` is all in the list's view now.
    pub(crate) fn in_view(&mut self, s: &Settings, size: (f32, f32), row: S::Row) -> bool {
        let view = self.view(s, size);
        let cols = view.cols;
        let mut placed = self.placed(&view);
        placed.any(|(r, y)| r.id == row && y >= cols.top && y + style::ROW <= cols.bottom)
    }
    /// Whether Tab reaches `row` now.
    pub(crate) fn tab_reaches(&mut self, s: &Settings, size: (f32, f32), row: S::Row) -> bool {
        let view = self.view(s, size);
        let focusables = self.focusables(&view, false);
        focusables.iter().any(|(t, _)| *t == Target::Row(row))
    }
    /// The names of the rows the list has now.
    pub(crate) fn row_names(&mut self, s: &Settings) -> Vec<String> {
        let view = self.view(s, (854.0, 480.0));
        view.rows.iter().map(|r| r.name.clone()).collect()
    }
    /// The captions of the rows the list has now, as the widget tree reads them.
    pub(crate) fn row_labels(&mut self, s: &Settings) -> Vec<String> {
        let view = self.view(s, (854.0, 480.0));
        let rows = view.rows.iter();
        rows.map(|r| r.label(r.value_text().as_deref())).collect()
    }
    /// The page list as last drawn: each place to pick a page.
    pub(crate) fn page_places(&self) -> Vec<(S::Page, [f32; 4], Part)> {
        self.drawn
            .as_ref()
            .map_or_else(Vec::new, |d| d.places.clone())
    }
    /// The collapsed row as last drawn, if the pages didn't fit: whether there is a page before
    /// and after the one it shows.
    pub(crate) fn strip_ends(&self) -> Option<(bool, bool)> {
        let strip = self.drawn.as_ref()?.strip.as_ref()?;
        Some((strip.0.has_prev, strip.0.has_next))
    }
    /// The page the page list lit, as last drawn.
    pub(crate) fn lit_page(&self) -> Option<S::Page> {
        self.drawn.as_ref()?.lit
    }
    /// The foot's buttons now, in order, with where they are.
    pub(crate) fn foot_at(
        &mut self,
        s: &Settings,
        size: (f32, f32),
    ) -> Vec<(Target<S::Page, S::Row>, [f32; 4])> {
        self.keep(s);
        let view = self.view(s, size);
        self.foot(&view.cols)
    }
}

#[cfg(test)]
mod tests;
