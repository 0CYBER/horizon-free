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

include!("settings_shell/draw.rs");
include!("settings_shell/model.rs");
include!("settings_shell/shell.rs");
include!("settings_shell/hosted.rs");

#[cfg(test)]
mod tests;
