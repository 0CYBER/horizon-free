//! `DebugOptionsScreen` (F3+F6): every debug entry with Off / In Overlay /
//! Always buttons, a search box over them, the two built-in profiles and the
//! debug overlay's GUI scale. The statuses live in `debug-profile.json`
//! (`horizon_client::debug_entries`).
//! https://mcsrc.dev/2/26.3/net/minecraft/client/gui/screens/debug/DebugOptionsScreen
use super::{
    Game, Screen,
    screen_info::{Tr, tr},
};
use horizon_client::{
    debug_entries::{Category, Entry, Profile, Status, search},
    hud::HudBatch,
    options_file::V,
    text::Text,
    ui::{self, EditBox, Scroll},
    widgets::{self, Narratable, ScreenInfo, What},
};
use mod_api::{DebugChart, DebugEntryStatus};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

/// `HeaderAndFooterLayout(this, 61, 33)`.
const HEADER: f32 = 61.0;
const FOOTER: f32 = 33.0;
/// `OptionList.getRowWidth` and `ITEM_HEIGHT`.
const ROW_WIDTH: f32 = 350.0;
const ITEM: f32 = 20.0;
/// `OptionEntry.BUTTON_WIDTH`, at the CycleButtons' 16 pixels high.
const BUTTON: f32 = 60.0;
/// The footer: two profile buttons, the GUI scale and Done, 4 pixels apart.
const FOOTER_BUTTONS: [f32; 4] = [120.0, 120.0, 110.0, 60.0];
/// `debug.options.warning`'s colour (-2142128) and the buttons' text colours.
const WARNING: u32 = 0xDF_5050;
const UNSELECTED: u32 = 0xBA_BABA;
const OVERLAY: u32 = 0xFF_FF55;
const NOT_ALLOWED: u32 = 0x80_8080;
/// `EditBox.SEARCH_HINT_STYLE`: `ChatFormatting.GRAY`.
const HINT: u32 = 0xAA_AAAA;

/// The open screen: its search box and the list's scroll.
pub(super) struct DebugOptionsUi {
    pub(super) search: EditBox,
    scroll: Scroll,
}

impl DebugOptionsUi {
    pub(super) fn search_focused(&self) -> bool {
        self.search.focused
    }
}

/// One list row (`AbstractOptionEntry`).
enum Row {
    Category(Category),
    Option(Entry),
}

/// `OptionList.updateSearch`: a category row before each category's entries.
fn rows(value: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut current = None;
    for entry in search(value) {
        if current != Some(entry.category) {
            rows.push(Row::Category(entry.category));
            current = Some(entry.category);
        }
        rows.push(Row::Option(entry));
    }
    rows
}

/// `AbstractSelectionList.contentHeight`.
fn content_height(n: usize) -> f32 {
    n as f32 * ITEM + 4.0
}
/// `getRowLeft`: the list spans the screen, its rows centred.
fn row_left(w: f32) -> f32 {
    (w / 2.0).floor() - ROW_WIDTH / 2.0
}
/// The three buttons' left edges (Off, In Overlay, Always) for a row whose
/// content starts at `x` (`extractContent`).
fn button_xs(content_x: f32) -> [f32; 3] {
    let start = content_x + ROW_WIDTH - 4.0 - 3.0 * BUTTON;
    [start, start + BUTTON, start + 2.0 * BUTTON]
}
/// The footer buttons' left edges and their row's top.
fn footer(w: f32, h: f32) -> ([f32; 4], f32) {
    let total: f32 = FOOTER_BUTTONS.iter().sum::<f32>() + 3.0 * 4.0;
    let mut x = ((w - total) / 2.0).floor();
    let mut xs = [0.0; 4];
    for (slot, width) in xs.iter_mut().zip(FOOTER_BUTTONS) {
        *slot = x;
        x += width + 4.0;
    }
    (xs, h - FOOTER + ((FOOTER - 20.0) / 2.0).floor())
}
/// The three buttons' statuses and texts, in their order on the row.
const BUTTONS: [(Status, &str, u32); 3] = [
    (Status::Never, "options.off", 0xFF_FFFF),
    (Status::InOverlay, "debug.entry.overlay", OVERLAY),
    (Status::AlwaysOn, "debug.entry.always", WARNING),
];

/// `OptionEntry.narrateButton`: what the entry is set to now, then the button's
/// text, with a cycle button's usage while it can be pressed. Its booleans
/// both show the same text, so that is also the value a press moves to.
fn status_button(name: &str, now: Status, button: Status, label: &str, tr: Tr<'_>) -> What {
    let now_key = match now {
        Status::AlwaysOn => "debug.entry.currently.alwaysOn",
        Status::InOverlay => "debug.entry.currently.inOverlay",
        Status::Never => "debug.entry.currently.never",
    };
    What::NamedCycle {
        title: tr("options.generic_value", &[&tr(now_key, &[name]), label]),
        next: label.to_owned(),
        active: now != button,
    }
}

/// The path of the entry `id` names, if there is one: a vanilla id with or without
/// `minecraft:`, or a mod's own id, which that prefix never goes in front of.
fn entry_path(id: &str) -> Option<&str> {
    let path = id
        .strip_prefix("minecraft:")
        .filter(|path| !path.contains(':'))
        .unwrap_or(id);
    horizon_client::debug_entries::entry(path).map(|_| path)
}

impl Game<'_> {
    /// `DebugScreenOverlay.showDebugScreen`: whether the debug overlay will draw this frame,
    /// accounting for enabled debug entries (including always-on entries while F3 is off) and
    /// HUD visibility (`hide_gui` hides it unless a screen or the title is open).
    pub(in crate::game) fn debug_overlay_visible(&self) -> bool {
        let screen_open = self.title.is_some() || self.screen != Screen::Playing;
        let reduced = self.reduced_debug_info();
        self.debug_entries.any_enabled(self.debug, reduced) && !(self.ui.hide_gui && !screen_open)
    }
    /// `DebugScreenEntryList.getStatus`, for a mod.
    pub(in crate::game) fn debug_entry_status(&self, id: &str) -> DebugEntryStatus {
        // The profile keeps the status of a removed mod's entry, which no longer exists.
        let Some(path) = entry_path(id) else {
            return DebugEntryStatus::Never;
        };
        match self.debug_entries.status(path) {
            Status::AlwaysOn => DebugEntryStatus::AlwaysOn,
            Status::InOverlay => DebugEntryStatus::InOverlay,
            Status::Never => DebugEntryStatus::Never,
        }
    }
    /// `DebugScreenEntryList.setStatus`, for a mod; only an entry that exists.
    pub(in crate::game) fn set_debug_entry_status(
        &mut self,
        id: &str,
        status: DebugEntryStatus,
    ) -> bool {
        let Some(path) = entry_path(id) else {
            return false;
        };
        let status = match status {
            DebugEntryStatus::AlwaysOn => Status::AlwaysOn,
            DebugEntryStatus::InOverlay => Status::InOverlay,
            DebugEntryStatus::Never => Status::Never,
        };
        self.debug_entries.set_status(path, status);
        true
    }
    /// `DebugScreenOverlay.showProfilerChart`, `showFpsCharts` and `showNetworkCharts`.
    pub(in crate::game) fn debug_chart_visible(&self, chart: DebugChart) -> bool {
        self.debug
            && match chart {
                DebugChart::Profiler => self.debug_charts.profiler.shown,
                DebugChart::Fps => self.debug_charts.fps,
                DebugChart::Network => self.debug_charts.network,
            }
    }
    /// The chart's F3 key, pressed only when it would change what `visible` asks for.
    pub(in crate::game) fn set_debug_chart_visible(&mut self, chart: DebugChart, visible: bool) {
        if self.debug_chart_visible(chart) == visible {
            return;
        }
        let mut overlay = self.debug;
        match chart {
            DebugChart::Profiler => self.debug_charts.profiler.toggle(&mut overlay),
            DebugChart::Fps => self.debug_charts.toggle_fps(&mut overlay),
            DebugChart::Network => self.debug_charts.toggle_network(&mut overlay),
        }
        self.set_debug_overlay(overlay);
    }
    /// `KeyboardHandler`'s F3+F6: closes the screen if it is open, else opens
    /// it over whatever screen yields (`canInterruptScreen`), closing that
    /// screen first.
    pub(super) fn toggle_debug_options(&mut self) {
        if self.screen == Screen::DebugOptions {
            self.close_debug_options();
            return;
        }
        if !debug_options_interrupts(self.screen, self.screen_over_playing()) {
            return;
        }
        self.close_screen_behind_debug_options();
        let mut search = EditBox::new(0.0, 0.0, (ROW_WIDTH / 3.0).floor(), 20.0);
        search.max_length = 32;
        self.debug_options = Some(DebugOptionsUi {
            search,
            scroll: Scroll::default(),
        });
        self.set_screen(Screen::DebugOptions);
        self.pause_menu = true;
        self.capture(false);
        self.mining = None;
    }
    /// The interrupted screen's own close (`Screen.onClose`): the containers
    /// hand their state back and a mod's hooks hear of the screen going. A
    /// screen whose close only swaps the screen (stats, links, the pause menu)
    /// yields by being overwritten instead.
    fn close_screen_behind_debug_options(&mut self) {
        match self.screen {
            Screen::Inventory | Screen::Creative => {
                self.close_container();
                self.pause_focus = None;
                self.set_screen(Screen::Playing);
                self.pause_menu = true;
                self.capture(true);
            }
            Screen::Mod => {
                if self.mod_screen_menu().is_some() {
                    self.close_container();
                }
                self.close_mod_screen();
            }
            _ => {}
        }
    }
    /// `Screen.onClose`: back to the title when no level is open, otherwise the game.
    pub(super) fn close_debug_options(&mut self) {
        self.debug_options = None;
        self.set_screen(Screen::Playing);
        self.capture(self.title.is_none());
    }
    /// The header's title row and warning (`init`'s vertical layout,
    /// centred in the header): the title's x, the row's top, the warning's
    /// lines with their y.
    fn debug_options_header(&self, w: f32) -> (f32, f32, Vec<(Text, f32)>) {
        let font = &self.gui.atlas.font;
        let title = Text::translate("debug.options.title", &[]);
        let warning = Text::translate("debug.options.warning", &[]).with_color(WARNING);
        let lines = font.split(&warning, ROW_WIDTH);
        let height = 20.0 + 8.0 + lines.len() as f32 * 9.0;
        let top = ((HEADER - height) / 2.0).floor();
        let third = (ROW_WIDTH / 3.0).floor();
        let tw = font.width_text(&title);
        let row = third + 8.0 + tw + 8.0 + third;
        let title_x = ((w - row) / 2.0).floor() + third + 8.0;
        let lines = lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| (line, top + 28.0 + i as f32 * 9.0))
            .collect();
        (title_x, top, lines)
    }
    /// `debugGuiScale`'s button: `GUI Scale: Unchanged`, `Auto` or the scale.
    fn debug_gui_scale_label(&self) -> Text {
        let value = Self::debug_gui_scale_value(self.settings.file.int("debugGuiScale"));
        Text::translate(
            "options.generic_value",
            &[Text::translate("options.guiScale", &[]), value],
        )
    }
    fn debug_gui_scale_value(scale: i32) -> Text {
        match scale {
            -1 => Text::translate("options.debugGuiScale.unchanged", &[]),
            0 => Text::translate("options.guiScale.auto", &[]),
            n => Text::literal(n.to_string()),
        }
    }
    /// `ClampingLazyMaxIntRange(-1, window.calculateScale(0, unicode))` as a
    /// CycleButton: the next value, or the previous one with Shift.
    fn next_debug_gui_scale(&self, back: bool) -> i32 {
        let size = self.renderer.as_ref().map_or([1280, 720], |r| {
            [r.config.width as i32, r.config.height as i32]
        });
        let max = horizon_client::window::calculate_scale(size, 0, self.settings.force_unicode);
        let current = self.settings.file.int("debugGuiScale").clamp(-1, max);
        match (back, current) {
            (false, c) if c >= max => -1,
            (false, c) => c + 1,
            (true, -1) => max,
            (true, c) => c - 1,
        }
    }
    fn cycle_debug_gui_scale(&mut self, back: bool) {
        let next = self.next_debug_gui_scale(back);
        self.settings.file.set("debugGuiScale", V::Int(next));
        self.settings.save(&Self::options_path());
    }
    pub(super) fn draw_debug_options(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        let Some(s) = self.debug_options.as_ref() else {
            self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
            self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
            return;
        };
        let (w, h) = (batch.width, batch.height);
        // extractBlurredBackground: the debug overlay goes under the screen.
        let size = self
            .renderer
            .as_ref()
            .map_or([w as u32, h as u32], |r| [r.config.width, r.config.height]);
        self.draw_debug_overlay_under(batch, size);
        let atlas = &self.gui.atlas;
        let in_world = self.player.is_some();
        ui::menu_background(batch, atlas, 0.0, 0.0, w, h, in_world);
        let reduced = self.reduced_debug_info();
        let rows = rows(&s.search.value);
        let (top, bottom) = (HEADER, h - FOOTER);
        let content = content_height(rows.len());
        self.debug_options
            .as_mut()
            .unwrap()
            .scroll
            .clamp(top, bottom, content);
        // The list's background and separators, then its clipped rows and scrollbar.
        ui::list_background(batch, atlas, top, bottom, in_world);
        ui::separators(batch, atlas, top, bottom, in_world);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let (title_x, header_top, lines) = self.debug_options_header(w);
        let gui_scale_label = self.debug_gui_scale_label();
        let next_gui_scale = self.next_debug_gui_scale(self.has_shift_down());
        widgets::begin_screen(|| ScreenInfo::new("debug_options", tr("debug.options.title", &[])));
        let s = self.debug_options.as_mut().unwrap();
        let first = batch.vertices.len();
        let left = row_left(w);
        let inside = cursor.1 >= top && cursor.1 < bottom;
        let mut tooltip = None;
        let list = widgets::key_of(&"debug options");
        widgets::narratable(|| {
            let hovered = (inside && ui::hovered(cursor, left, top, ROW_WIDTH, bottom - top))
                .then(|| ((cursor.1 - top - 2.0 + s.scroll.amount.trunc()) / ITEM).floor())
                .filter(|&row| row >= 0.0 && row < rows.len() as f32);
            let rect = [0.0, top, w, bottom - top];
            Narratable::container_list(rows.len(), hovered.map(|row| row as usize), rect).key(list)
        });
        for (i, row) in rows.iter().enumerate() {
            let y = top + 2.0 - s.scroll.amount.trunc() + i as f32 * ITEM;
            if y + ITEM < top || y > bottom {
                continue;
            }
            let (cx, cy) = (left + 2.0, y + 2.0);
            match row {
                Row::Category(category) => {
                    let label = Text::translate(category.translation_key(), &[])
                        .bold()
                        .underlined();
                    let lw = atlas.font.width_text(&label);
                    let lx = (cx + (ROW_WIDTH - 4.0) / 2.0 - (lw + 8.0) / 2.0).floor() + 4.0;
                    batch.text_styled(atlas, &label, lx, cy + 4.0, u32::MAX, true);
                    widgets::narratable(|| {
                        Narratable::text(label.plain(), [lx - 4.0, cy, lw + 8.0, 17.0])
                            .without_tooltip()
                            .child_of(list, i)
                    });
                }
                Row::Option(entry) => {
                    let allowed = entry.reduced || !reduced;
                    let name = if allowed {
                        Text::literal(entry.path)
                    } else {
                        Text::literal(entry.path).italic().with_color(NOT_ALLOWED)
                    };
                    batch.text_styled(atlas, &name, cx, cy + 5.0, u32::MAX, true);
                    let xs = button_xs(cx);
                    let status = self.debug_entries.status(entry.path);
                    for ((status_of, key, color), x) in BUTTONS.into_iter().zip(xs) {
                        let selected = status == status_of;
                        let label = Text::translate(key, &[]).with_color(if selected {
                            color
                        } else {
                            UNSELECTED
                        });
                        let hover = inside && ui::hovered(cursor, x, cy, BUTTON, 16.0);
                        ui::button(batch, atlas, x, cy, BUTTON, 16.0, &label, !selected, hover);
                        widgets::last_narratable(|n| {
                            n.what =
                                status_button(entry.path, status, status_of, &label.plain(), &tr);
                            n.key = widgets::key_of(&(entry.path, key));
                            n.hovered = Some(hover);
                            n.hint = Some(String::new());
                            n.parent = Some((list, i));
                        });
                    }
                    if !allowed && inside && ui::hovered(cursor, cx, y, xs[0] - cx, ITEM) {
                        tooltip = Some(Text::translate("debug.options.notAllowed.tooltip", &[]));
                    }
                }
            }
        }
        batch.clip_since(first, 0.0, top, w, bottom);
        ui::scrollbar(
            batch,
            atlas,
            left + ROW_WIDTH + 8.0,
            top,
            bottom,
            content,
            s.scroll.amount.trunc(),
        );
        // The header: title, search box, warning.
        let title = Text::translate("debug.options.title", &[]);
        batch.text_styled(atlas, &title, title_x, header_top + 5.0, u32::MAX, true);
        s.search.x = title_x + atlas.font.width_text(&title) + 8.0;
        s.search.y = header_top;
        let hovered = s.search.hovered_at(cursor);
        s.search.draw_hovered(batch, atlas, None, hovered);
        // The header's box is added before the list.
        widgets::last_narratable_at(0, |n| {
            if let What::EditBox { message, .. } = &mut n.what {
                *message = tr("debug.options.search", &[]);
            }
        });
        if s.search.value.is_empty() {
            let hint = Text::translate("debug.options.search", &[])
                .with_color(HINT)
                .italic();
            batch.text_styled(
                atlas,
                &hint,
                s.search.text_x(),
                s.search.text_y(),
                u32::MAX,
                true,
            );
        }
        for (line, y) in &lines {
            let lw = atlas.font.width_text(line);
            batch.text_styled(atlas, line, ((w - lw) / 2.0).floor(), *y, u32::MAX, true);
        }
        // The footer.
        let (xs, fy) = footer(w, h);
        let labels = [
            Text::translate(Profile::Default.translation_key(), &[]),
            Text::translate(Profile::Performance.translation_key(), &[]),
            gui_scale_label,
            Text::translate("gui.done", &[]),
        ];
        let active = [
            !self.debug_entries.is_using_profile(Profile::Default),
            !self.debug_entries.is_using_profile(Profile::Performance),
            true,
            true,
        ];
        for (i, label) in labels.iter().enumerate() {
            let hover = ui::hovered(cursor, xs[i], fy, FOOTER_BUTTONS[i], 20.0);
            if i == 3 {
                horizon_client::widgets::declare_action(
                    horizon_client::widgets::Action::Done,
                    [xs[i], fy, FOOTER_BUTTONS[i], 20.0],
                    true,
                );
            }
            ui::button(
                batch,
                atlas,
                xs[i],
                fy,
                FOOTER_BUTTONS[i],
                20.0,
                label,
                active[i],
                hover,
            );
            if i == 2 {
                widgets::last_narratable(|n| {
                    n.what = What::Cycle {
                        message: label.plain(),
                        next: Self::debug_gui_scale_value(next_gui_scale).plain(),
                        active: true,
                    };
                });
            }
            if i == 2 && hover {
                tooltip = Some(Text::translate("options.debugGuiScale.tooltip", &[]));
            }
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        if let Some(tooltip) = tooltip {
            let lines = atlas.font.split(&tooltip, 200.0);
            ui::tooltip(batch, atlas, &lines, cursor);
        }
    }
    /// A left click: a status button, the search box, a footer button.
    pub(super) fn debug_options_click(&mut self) {
        let cursor = self.cursor.input();
        let Some(mut s) = self.debug_options.take() else {
            return;
        };
        let (w, h) = self.gui_size();
        let (top, bottom) = (HEADER, h - FOOTER);
        let rows = rows(&s.search.value);
        let left = row_left(w);
        // A press on the scrollbar holds it and clicks nothing else.
        if s.scroll.press(
            cursor,
            left + ROW_WIDTH + 8.0,
            top,
            bottom,
            content_height(rows.len()),
        ) {
            self.debug_options = Some(s);
            return;
        }
        let shift = self.has_shift_down();
        s.search.focused = ui::hovered(
            cursor,
            s.search.x,
            s.search.y,
            s.search.width,
            s.search.height,
        );
        if s.search.focused {
            s.search.click(&self.gui.atlas, cursor.0, shift, false);
        }
        let inside = cursor.1 >= top && cursor.1 < bottom;
        let mut clicked = None;
        if inside {
            for (i, row) in rows.iter().enumerate() {
                let Row::Option(entry) = row else { continue };
                let cy = top + 2.0 - s.scroll.amount.trunc() + i as f32 * ITEM + 2.0;
                let status = self.debug_entries.status(entry.path);
                for ((status_of, _, _), x) in BUTTONS.into_iter().zip(button_xs(left + 2.0)) {
                    if status != status_of && ui::hovered(cursor, x, cy, BUTTON, 16.0) {
                        clicked = Some((entry.path, status_of));
                    }
                }
            }
        }
        self.debug_options = Some(s);
        if let Some((path, status)) = clicked {
            // OptionEntry.setValue.
            self.audio.play_button_click();
            self.debug_entries.set_status(path, status);
            return;
        }
        let (xs, fy) = footer(w, h);
        let Some(i) = (0..4).find(|&i| ui::hovered(cursor, xs[i], fy, FOOTER_BUTTONS[i], 20.0))
        else {
            return;
        };
        match i {
            0 | 1 => {
                let profile = if i == 0 {
                    Profile::Default
                } else {
                    Profile::Performance
                };
                if self.debug_entries.is_using_profile(profile) {
                    return;
                }
                self.audio.play_button_click();
                self.debug_entries.load_profile(profile);
            }
            2 => {
                self.audio.play_button_click();
                self.cycle_debug_gui_scale(shift);
            }
            _ => {
                self.audio.play_button_click();
                self.close_debug_options();
            }
        }
    }
    /// The mouse wheel over the list (`scrollRate`: half a row).
    pub(super) fn debug_options_scroll(&mut self, delta: f32) {
        let (_, h) = self.gui_size();
        if let Some(s) = &mut self.debug_options {
            let content = content_height(rows(&s.search.value).len());
            s.scroll
                .wheel(delta, ITEM / 2.0, HEADER, h - FOOTER, content);
        }
    }
    /// The pointer moved while the list's scrollbar is held.
    pub(super) fn debug_options_drag(&mut self) {
        let (_, h) = self.gui_size();
        let y = self.cursor.input().1;
        if let Some(s) = &mut self.debug_options
            && s.scroll.held()
        {
            let content = content_height(rows(&s.search.value).len());
            s.scroll.drag(y, HEADER, h - FOOTER, content);
        }
    }
    /// The button came up: the scrollbar lets go.
    pub(super) fn debug_options_release(&mut self) {
        if let Some(s) = &mut self.debug_options {
            s.scroll.release();
        }
    }
    /// A key the debug keys left: Escape closes, the rest edits the search.
    pub(super) fn debug_options_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let PhysicalKey::Code(key) = event.physical_key else {
            return;
        };
        if key == KeyCode::Escape {
            self.close_debug_options();
            return;
        }
        let shortcut = self.edit_shortcut(event);
        let ctrl = self.has_control_down_with_quirk();
        let shift = self.has_shift_down();
        let types_text = self.types_text();
        let Some(s) = &mut self.debug_options else {
            return;
        };
        if !s.search.focused {
            return;
        }
        if let Some(shortcut) = shortcut {
            s.search.shortcut(shortcut, &mut self.clipboard);
        } else if !s.search.key(key, ctrl, shift)
            && types_text
            && let Some(text) = event.text.as_deref()
        {
            self.debug_options_type(text);
        }
    }
    /// One character off the search box, for the controller's on-screen keyboard.
    pub(super) fn debug_options_backspace(&mut self) {
        if let Some(s) = &mut self.debug_options
            && s.search.focused
        {
            s.search.key(KeyCode::Backspace, false, false);
        }
    }
    /// Characters typed into the search box (`EditBox.charTyped`).
    pub(super) fn debug_options_type(&mut self, typed: &str) {
        let allowed: String = typed
            .chars()
            .filter(|&c| c != '\u{a7}' && c >= ' ' && c != '\u{7f}')
            .collect();
        if let Some(s) = &mut self.debug_options
            && s.search.focused
            && !allowed.is_empty()
        {
            s.search.insert_text(&allowed);
        }
    }
}

/// `Minecraft.canInterruptScreen` (Gui): whether F3+F6 opens the debug
/// options screen over `screen`, closing it first. `Screen
/// .canInterruptWithAnotherScreen` defaults to `shouldCloseOnEsc`, so every
/// screen Escape closes yields; the death screen and the level teardown keep
/// theirs; the title explicitly allows interruption. The text-box screens
/// (chat, options, sign, book, the search tabs) do not reach it either: a
/// focused box takes every key press first. A playing overlay (a dialog, a
/// prompt) keeps its own Esc. The credits' close is fallible and this path is
/// not, so it keeps its screen too (vanilla interrupts it).
fn debug_options_interrupts(screen: Screen, playing_overlay: bool) -> bool {
    match screen {
        Screen::Playing | Screen::Paused => !playing_overlay,
        Screen::Inventory
        | Screen::Creative
        | Screen::GameModeSwitcher
        | Screen::Stats
        | Screen::Advancements
        | Screen::Friends
        | Screen::Social
        | Screen::ServerLinks
        | Screen::ConfirmLink
        | Screen::DialogWarning
        | Screen::DemoIntro
        | Screen::Mod => true,
        Screen::Chat
        | Screen::Options
        | Screen::WorldOptions
        | Screen::CommandBlock
        | Screen::BlockEditor
        | Screen::Dead
        | Screen::Win
        | Screen::DebugOptions
        | Screen::HudEditor
        | Screen::Overlay(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_put_a_category_before_each_section() {
        let all = rows("");
        // The renderers `debug_renderer_tests` registers stay for the whole test process.
        let native = |r: &&Row| matches!(r, Row::Option(e) if e.path.contains(':'));
        assert_eq!(all.iter().filter(|r| !native(r)).count(), 51);
        assert!(matches!(all[0], Row::Category(Category::Text)));
        let renderer = all
            .iter()
            .position(|r| matches!(r, Row::Category(Category::Renderer)))
            .unwrap();
        assert!(matches!(all[renderer + 1], Row::Option(e) if e.path == "3d_crosshair"));
        // A search inside one section shows only its heading.
        let hitboxes = rows("hitbox");
        assert_eq!(hitboxes.len(), 2);
        assert!(matches!(hitboxes[0], Row::Category(Category::Renderer)));
    }

    #[test]
    fn the_layout_matches_vanilla_at_854_by_480() {
        // 854x480 at GUI scale 2 is 427x240.
        assert_eq!(row_left(427.0), 38.0);
        assert_eq!(button_xs(40.0), [206.0, 266.0, 326.0]);
        assert_eq!(footer(427.0, 240.0), ([2.0, 126.0, 250.0, 364.0], 213.0));
    }

    /// `OptionEntry.narrateButton`: the entry's present status, then the button.
    #[test]
    fn a_status_button_says_the_entry_its_status_and_itself() {
        let tr = |key: &str, args: &[&str]| format!("{key}({})", args.join(", "));
        let button = |of, label: &str| status_button("fps", Status::AlwaysOn, of, label, &tr);
        assert_eq!(
            button(Status::InOverlay, "In Overlay"),
            What::NamedCycle {
                title: "options.generic_value(debug.entry.currently.alwaysOn(fps), In Overlay)"
                    .into(),
                next: "In Overlay".into(),
                active: true,
            }
        );
        assert!(matches!(
            button(Status::AlwaysOn, "Always"),
            What::NamedCycle { active: false, .. }
        ));
    }

    /// F3+F6 interrupts every screen whose Esc would close it
    /// (`Minecraft.canInterruptScreen`), and none whose would not.
    #[test]
    fn the_debug_options_screen_interrupts_what_escape_would_close() {
        assert!(debug_options_interrupts(Screen::Playing, false));
        assert!(debug_options_interrupts(Screen::Paused, false));
        assert!(!debug_options_interrupts(Screen::Playing, true));
        assert!(!debug_options_interrupts(Screen::Paused, true));
        for screen in [
            Screen::Inventory,
            Screen::Creative,
            Screen::GameModeSwitcher,
            Screen::Stats,
            Screen::Advancements,
            Screen::Friends,
            Screen::Social,
            Screen::ServerLinks,
            Screen::ConfirmLink,
            Screen::DialogWarning,
            Screen::DemoIntro,
            Screen::Mod,
        ] {
            assert!(
                debug_options_interrupts(screen, false),
                "{} yields",
                screen.id()
            );
        }
        for screen in [
            Screen::Dead,
            Screen::Chat,
            Screen::Options,
            Screen::WorldOptions,
            Screen::CommandBlock,
            Screen::BlockEditor,
            Screen::Win,
        ] {
            assert!(
                !debug_options_interrupts(screen, false),
                "{} keeps its screen",
                screen.id()
            );
        }
    }

    fn title_game<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    ) -> Game<'a> {
        use super::super::*;
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = execution_role::ExecutionRole::IntegratedServer;
        let res = resources.insert(loaded.resources);
        let mut game = Game::new(
            res,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.title = Some(game.new_title(std::path::PathBuf::from("saves")));
        game
    }

    /// The frames between two paints of the overlay draw its boxes with a pack's `core/gui` too.
    #[test]
    #[ignore = "daily"]
    fn a_copied_debug_overlay_draws_as_a_painted_one_with_a_packs_gui_shader() {
        use horizon_assets::resource_source::ResourceSource;
        use horizon_client::hud::{Blend, HudAtlas};
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let shader = "assets/minecraft/shaders/core/gui.fsh";
        let vanilla = std::fs::read_to_string(root.join(shader)).unwrap();
        let pack = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(pack.path().join(shader).parent().unwrap()).unwrap();
        let red = vanilla.replace(
            "vec4 color = vertexColor;",
            "vec4 color = vec4(1, 0, 0, 1);",
        );
        assert_ne!(red, vanilla);
        std::fs::write(pack.path().join(shader), red).unwrap();
        let mut resources = None;
        let mut game = title_game(&mut resources);
        game.gui.atlas = HudAtlas::build_over(
            &ResourceSource::directory(pack.path().to_owned()),
            &ResourceSource::directory(root),
        )
        .unwrap();
        assert!(game.gui.atlas.gui_shader.is_some());
        game.debug_entries
            .set_status("fps", horizon_client::debug_entries::Status::AlwaysOn);
        let draw = |game: &Game<'_>| {
            let mut batch = HudBatch::new([1280, 720], game.settings.gui_scale_inputs());
            game.draw_debug_overlay_under(&mut batch, [1280, 720]);
            batch
        };
        // A paint is kept for 50 ms: wait until the last one is stale, then draw twice within that.
        let repaint = std::time::Duration::from_millis(50);
        let (painted, copied) = (0..20)
            .find_map(|_| {
                std::thread::sleep(repaint);
                let start = std::time::Instant::now();
                let drawn = (draw(&game), draw(&game));
                (start.elapsed() < repaint).then_some(drawn)
            })
            .expect("two draws of the overlay within 50 ms");
        assert!(
            painted
                .blends
                .iter()
                .any(|(_, blend)| matches!(blend, Blend::GuiFill(..)))
        );
        assert_eq!(copied.blends, painted.blends);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&copied.vertices),
            bytemuck::cast_slice::<_, u8>(&painted.vertices)
        );
    }

    /// A mod reads and sets an entry's status and the charts, as the F3 keys and screen do.
    #[test]
    #[ignore = "daily"]
    fn a_mod_reads_and_sets_debug_entries_and_charts() {
        use mod_api::{DebugChart, DebugEntryStatus};
        let mut resources = None;
        let mut game = title_game(&mut resources);
        game.debug_entries = Default::default();
        assert!(game.set_debug_entry_status("minecraft:fps", DebugEntryStatus::AlwaysOn));
        assert_eq!(game.debug_entry_status("fps"), DebugEntryStatus::AlwaysOn);
        assert!(!game.set_debug_entry_status("no_such_entry", DebugEntryStatus::AlwaysOn));
        assert_eq!(
            game.debug_entry_status("no_such_entry"),
            DebugEntryStatus::Never
        );
        // A removed mod's entry is still in the profile and reads as `Never`.
        game.debug_entries.set_status(
            "gone:stats",
            horizon_client::debug_entries::Status::AlwaysOn,
        );
        assert_eq!(
            game.debug_entry_status("gone:stats"),
            DebugEntryStatus::Never
        );
        assert_eq!(super::entry_path("minecraft:fps"), Some("fps"));
        assert_eq!(super::entry_path("minecraft:gone:stats"), None);
        assert!(!game.debug_chart_visible(DebugChart::Fps));
        game.set_debug_chart_visible(DebugChart::Fps, true);
        assert!(game.debug && game.debug_chart_visible(DebugChart::Fps));
        game.set_debug_chart_visible(DebugChart::Network, true);
        assert!(game.debug_chart_visible(DebugChart::Network));
        assert!(!game.debug_chart_visible(DebugChart::Fps));
        game.set_debug_chart_visible(DebugChart::Network, false);
        assert!(game.debug && !game.debug_chart_visible(DebugChart::Network));
        game.set_debug_chart_visible(DebugChart::Profiler, true);
        game.set_debug_chart_visible(DebugChart::Profiler, true);
        assert!(game.debug_chart_visible(DebugChart::Profiler));
    }

    #[test]
    #[ignore = "daily"]
    fn title_debug_overlay_draws_without_a_level() {
        use horizon_client::debug_entries::Status;
        use horizon_client::debug_keys::KeyAction;
        use mod_api::prelude::ClientViewClientHost;
        let mut resources = None;
        let mut game = title_game(&mut resources);
        assert!(game.player.is_none() && game.renderer.is_none() && game.integrated.is_none());
        assert!(!ClientViewClientHost::debug_overlay_visible(&game));
        game.debug_key(KeyCode::F3, KeyAction::Press);
        game.debug_key(KeyCode::F3, KeyAction::Release);
        assert!(
            game.debug,
            "the ordinary F3 toggle already reaches the title"
        );
        assert!(ClientViewClientHost::debug_overlay_visible(&game));
        let mut overlay = HudBatch::new([1280, 720], game.settings.gui_scale_inputs());
        game.draw_debug_overlay_under(&mut overlay, [1280, 720]);
        assert!(
            !overlay.vertices.is_empty(),
            "F3 must paint even without a level"
        );
        assert!(game.title.is_some());
        // Gui treats the title as an open screen even when F1 hides the HUD.
        game.ui.hide_gui = true;
        assert!(ClientViewClientHost::debug_overlay_visible(&game));
        let mut hidden_hud = HudBatch::new([1280, 720], game.settings.gui_scale_inputs());
        game.draw_debug_overlay_under(&mut hidden_hud, [1280, 720]);
        assert!(!hidden_hud.vertices.is_empty());
        // With F1 hiding the HUD and no screen open, the debug overlay does not draw.
        let saved_title = game.title.take();
        assert!(!ClientViewClientHost::debug_overlay_visible(&game));
        game.title = saved_title;
        game.ui.hide_gui = false;
        game.debug_key(KeyCode::F3, KeyAction::Press);
        game.debug_key(KeyCode::F3, KeyAction::Release);
        assert!(!game.debug);
        assert!(!ClientViewClientHost::debug_overlay_visible(&game));
        // An always-on debug entry keeps the overlay visible even with F3 off.
        game.debug_entries.set_status("fps", Status::AlwaysOn);
        assert!(ClientViewClientHost::debug_overlay_visible(&game));
    }

    #[test]
    #[ignore = "daily"]
    fn title_debug_options_open_draw_and_return_without_a_level() {
        use horizon_client::debug_keys::KeyAction;
        let mut resources = None;
        let mut game = title_game(&mut resources);
        let original_title = game.title.as_ref().unwrap().screen_key();
        assert!(!game.captured);
        game.debug_key(KeyCode::F3, KeyAction::Press);
        game.debug_key(KeyCode::F6, KeyAction::Press);
        assert!(
            game.screen == Screen::DebugOptions,
            "F3+F6 must open over the title"
        );
        assert!(game.debug_options.is_some());
        // RedrawRequested only updates the world, spawns a player and ticks
        // gameplay when title.is_none(). Keep that no-level sentinel intact.
        assert!(
            game.title.is_some(),
            "F6 must not enable the world-entry gates"
        );
        assert!(
            !game.title_input_active(),
            "the covered title must not take input"
        );
        assert!(
            game.shows_panorama(),
            "the level-less options retain the panorama"
        );
        assert!(game.player.is_none() && game.renderer.is_none() && game.integrated.is_none());
        let frame = game.hud([1280, 720]);
        assert!(
            !frame.vertices.is_empty(),
            "the actual debug options screen must paint"
        );
        assert!(
            game.title.is_some(),
            "drawing options must keep world entry disabled"
        );
        horizon_client::widgets::end_frame(1);
        assert!(
            horizon_client::widgets::last().iter().any(|w| {
                w.label == horizon_client::lang::get(Profile::Performance.translation_key())
            }),
            "debug options buttons, rather than title buttons, must be visible"
        );
        game.debug_options.as_mut().unwrap().search.focused = true;
        assert!(
            game.text_field_focused(),
            "the covered title must not hide search focus"
        );
        game.ime_commit("fps");
        assert_eq!(game.debug_options.as_ref().unwrap().search.value, "fps");
        game.debug_options.as_mut().unwrap().search.focused = false;
        game.debug_key(KeyCode::F6, KeyAction::Release);
        game.debug_key(KeyCode::F6, KeyAction::Press);
        assert!(game.screen == Screen::Playing);
        assert!(game.title.is_some() && game.debug_options.is_none());
        assert_eq!(game.title.as_ref().unwrap().screen_key(), original_title);
        assert!(
            !game.captured,
            "closing a title screen must not capture the pointer"
        );
        game.debug_key(KeyCode::F6, KeyAction::Release);
        game.debug_key(KeyCode::F3, KeyAction::Release);
        assert!(
            !game.debug,
            "a used debug combination does not toggle the overlay"
        );
        game.debug_key(KeyCode::F3, KeyAction::Press);
        game.debug_key(KeyCode::F6, KeyAction::Press);
        let (w, h) = game.gui_size();
        let (xs, y) = footer(w, h);
        game.cursor = (xs[3] + 1.0, y + 1.0).into();
        game.debug_options_click();
        assert!(game.title.is_some() && game.debug_options.is_none());
        assert!(
            !game.captured,
            "Done also returns without grabbing the pointer"
        );
        assert!(game.screen == Screen::Playing);
        game.title.as_mut().unwrap().mode = horizon_client::title::Mode::Select {
            worlds: Vec::new(),
            selected: None,
        };
        let selection = game.title.as_ref().unwrap().screen_key();
        game.debug_key(KeyCode::F6, KeyAction::Release);
        game.debug_key(KeyCode::F6, KeyAction::Press);
        assert!(game.debug_options.is_none());
        assert_eq!(game.title.as_ref().unwrap().screen_key(), selection);
    }
}
