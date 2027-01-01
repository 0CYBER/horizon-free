//! Screen narration: what the narrator reads of the open screen and when, as
//! `Screen` does (`init`'s `triggerImmediateNarration`, `afterMouseMove`,
//! `afterMouseAction`, `afterKeyboardAction`, `updateNarratorStatus`,
//! `handleDelayedNarration`, `updateNarrationState`).
//!
//! Horizon's screens are drawn, not built from widget objects, so they record
//! their narration as they draw (`widgets::begin_screen`, `widgets::narratable`)
//! and [`ScreenNarrator::frame`] reads the last drawn frame's: a new screen id
//! is a screen opening (`init`), a new GUI size the same screen resized. The
//! input events the game hands it schedule the narration, and the frames run
//! it when due. The frames only record while the narrator can speak
//! (`shouldRunNarration`), whatever its status.
use crate::widgets::{self, ElementType, ListKind, Narratable, Narration, ScreenInfo, What};
use horizon_narrator::screen::{Output, Priority, ScreenNarration, Trigger, find_narratable};
use std::collections::HashMap;
use std::time::Instant;

/// `InputType`: what the player used last on a screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputType {
    #[default]
    None,
    Mouse,
    KeyboardArrow,
    KeyboardTab,
}

impl InputType {
    pub fn is_keyboard(self) -> bool {
        matches!(self, InputType::KeyboardArrow | InputType::KeyboardTab)
    }
}

/// A translation key and its arguments to text (`Component.translatable`).
pub type Translate<'a> = &'a dyn Fn(&str, &[&str]) -> String;

/// `Component.translatable(key, args)` in the current language.
pub fn translate(key: &str, args: &[&str]) -> String {
    let args: Vec<&dyn std::fmt::Display> =
        args.iter().map(|a| a as &dyn std::fmt::Display).collect();
    crate::lang::tr(key, &args)
}

/// The open screen's narration.
#[derive(Debug)]
struct Open {
    id: String,
    /// The GUI size it was laid out for: a new one is `init` again.
    gui: (f32, f32),
    state: ScreenNarration,
    /// Each container list row's `lastNarratable`, by list and row.
    row_last: HashMap<(u64, usize), u64>,
    /// `LevelLoadingScreen.lastNarration`.
    last_repeat: i64,
}

/// The screens' narration: the open screen's state, the player's last input
/// type (`Minecraft.lastInputType`) and the widget a click focused.
#[derive(Debug)]
pub struct ScreenNarrator {
    epoch: Instant,
    /// The clock tests set; `None` reads `epoch`.
    clock: Option<i64>,
    open: Option<Open>,
    input: InputType,
    /// `ContainerEventHandler.mouseClicked`'s `setFocused`: the widget last
    /// clicked keeps the focus until the screen changes.
    click_focus: Option<u64>,
    /// The last drawn frame's records.
    frame: Narration,
    /// `widgets::generation` when `frame` was read.
    generation: u64,
    /// The frames record their narration.
    recording: bool,
    /// The first frame was read: the narrator was there from the start.
    started: bool,
    /// The narrator came on while the game ran: the frame of this generation
    /// is the screen already open, which vanilla narrated silently all along.
    adopt: Option<u64>,
    /// `updateNarratorStatus` before that screen was read.
    pending_status: Option<(i64, bool, Trigger)>,
}

impl Default for ScreenNarrator {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            clock: None,
            open: None,
            input: InputType::None,
            click_focus: None,
            frame: Narration::default(),
            generation: 0,
            recording: false,
            started: false,
            adopt: None,
            pending_status: None,
        }
    }
}

/// The context `updateNarrationState` reads: the frame, the mouse, focus.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    frame: &'a Narration,
    info: &'a ScreenInfo,
    cursor: (f32, f32),
    click_focus: Option<u64>,
    /// The controller's focus ring (GUI pixels).
    pad_focus: Option<[f32; 4]>,
    input: InputType,
    /// `init`'s narration runs before the screen renders: nothing is hovered.
    init: bool,
    /// The frame's tooltip is the hovered widget's (HINT). Not inside a
    /// group, whose tooltips (a recipe's item) aren't its widgets'.
    tooltips: bool,
    tr: Translate<'a>,
}

fn contains([x, y, w, h]: [f32; 4], (cx, cy): (f32, f32)) -> bool {
    cx >= x && cy >= y && cx < x + w && cy < y + h
}

fn same_rect(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(p, q)| (p - q).abs() < 0.5)
}

fn num(n: usize) -> String {
    n.to_string()
}

impl Ctx<'_> {
    fn tr(&self, key: &str, args: &[&str]) -> String {
        (self.tr)(key, args)
    }
    /// The row widgets of the container list keyed `list`.
    fn children(&self, list: u64) -> impl Iterator<Item = &Narratable> {
        self.frame
            .items
            .iter()
            .filter(move |n| n.parent.is_some_and(|(l, _)| l == list))
    }
    /// `isFocused`: the drawer's focus, a click's, or the controller's ring.
    /// A container list is focused with one of its widgets.
    fn focused(&self, n: &Narratable) -> bool {
        n.focused
            || self.click_focus == Some(n.identity())
            || self.pad_focus.is_some_and(|r| same_rect(r, n.rect))
            || matches!(n.what, What::ContainerList { .. })
                && self.children(n.identity()).any(|c| self.focused(c))
    }
    /// `isHovered`; a list's is a row under the mouse.
    fn hovered(&self, n: &Narratable) -> bool {
        !self.init
            && match &n.what {
                What::List { hovered, .. } => hovered.is_some(),
                What::ContainerList { hovered_row, .. } => hovered_row.is_some(),
                _ => n.hovered.unwrap_or_else(|| contains(n.rect, self.cursor)),
            }
    }
    /// `narrationPriority`. A group's is HOVERED while it is visible.
    fn priority(&self, n: &Narratable) -> Priority {
        if let What::Group { visible } = n.what {
            return if visible {
                Priority::Hovered
            } else {
                Priority::None
            };
        }
        if self.focused(n) {
            Priority::Focused
        } else if self.hovered(n) {
            Priority::Hovered
        } else {
            Priority::None
        }
    }
    fn priorities(&self, items: &[&Narratable]) -> Vec<(u64, Priority)> {
        items
            .iter()
            .map(|n| (n.identity(), self.priority(n)))
            .collect()
    }
}

/// `Screen.updateNarrationState`: the title (or the screen's own elements),
/// then the narrated widget.
fn update_narration_state(
    out: &mut Output<'_>,
    ctx: &Ctx<'_>,
    last: &mut Option<u64>,
    row_last: &mut HashMap<(u64, usize), u64>,
) {
    let info = ctx.info;
    let replaces_title =
        |e: &&(ElementType, u32, Vec<String>)| e.0 == ElementType::Title && e.1 == 0;
    match info.extra.iter().find(replaces_title) {
        Some((_, _, lines)) => out.add_lines(ElementType::Title, lines.clone()),
        None => out.add(ElementType::Title, info.title.clone()),
    }
    for (kind, depth, lines) in info.extra.iter().filter(|e| !replaces_title(e)) {
        add_at(out, *depth, *kind, lines.clone());
    }
    if info.widgets {
        update_narrated_widget(out, ctx, last, row_last);
    }
}

fn add_at(out: &mut Output<'_>, depth: u32, kind: ElementType, lines: Vec<String>) {
    if depth == 0 {
        out.add_lines(kind, lines);
    } else {
        add_at(&mut out.nest(), depth - 1, kind, lines);
    }
}

/// `Screen.updateNarratedWidget`: the active narratables in tab order, the
/// one `findNarratableWidget` picks with its position, or how to navigate.
fn update_narrated_widget(
    out: &mut Output<'_>,
    ctx: &Ctx<'_>,
    last: &mut Option<u64>,
    row_last: &mut HashMap<(u64, usize), u64>,
) {
    let mut active: Vec<&Narratable> = ctx
        .frame
        .items
        .iter()
        .filter(|n| n.parent.is_none() && n.is_active())
        .collect();
    active.sort_by_key(|n| n.order);
    let entries = ctx.priorities(&active);
    match find_narratable(&entries, *last) {
        Some((i, priority)) => {
            if priority.is_terminal() {
                *last = Some(entries[i].0);
            }
            if active.len() > 1 {
                out.add(
                    ElementType::Position,
                    ctx.tr(
                        "narrator.position.screen",
                        &[&num(i + 1), &num(active.len())],
                    ),
                );
                if priority == Priority::Focused {
                    let usage = ctx.info.usage.clone();
                    out.add(
                        ElementType::Usage,
                        usage.unwrap_or_else(|| ctx.tr("narration.component_list.usage", &[])),
                    );
                }
            }
            narrate(&mut out.nest(), active[i], ctx, row_last);
        }
        None if ctx.info.navigation => {
            out.add(ElementType::Usage, ctx.tr("narrator.screen.usage", &[]));
        }
        None => {}
    }
}

/// `AbstractWidget.updateNarration`: the widget's `updateWidgetNarration`,
/// then its tooltip's (HINT).
fn narrate(
    out: &mut Output<'_>,
    n: &Narratable,
    ctx: &Ctx<'_>,
    row_last: &mut HashMap<(u64, usize), u64>,
) {
    let focused = ctx.focused(n);
    // AbstractWidget.defaultButtonNarrationText's usage.
    let button_usage = |out: &mut Output<'_>, active: bool| {
        if active {
            let key = if focused {
                "narration.button.usage.focused"
            } else {
                "narration.button.usage.hovered"
            };
            out.add(ElementType::Usage, ctx.tr(key, &[]));
        }
    };
    // CycleButton.updateWidgetNarration's usage: the value a click moves to.
    let cycle_usage = |out: &mut Output<'_>, next: &str, active: bool| {
        if active {
            let key = if focused {
                "narration.cycle_button.usage.focused"
            } else {
                "narration.cycle_button.usage.hovered"
            };
            out.add(ElementType::Usage, ctx.tr(key, &[next]));
        }
    };
    match &n.what {
        What::Button { message, active } => {
            out.add(ElementType::Title, ctx.tr("gui.narrate.button", &[message]));
            button_usage(out, *active);
        }
        What::Named { title, active } => {
            out.add(ElementType::Title, title.clone());
            button_usage(out, *active);
        }
        What::Toggle { message, open } => {
            let (state, usage) = match (open, focused) {
                (true, true) => ("open", "focused.close"),
                (true, false) => ("open", "hovered.close"),
                (false, true) => ("closed", "focused.open"),
                (false, false) => ("closed", "hovered.open"),
            };
            let title = crate::widgets::join_for_narration(&[
                &ctx.tr("gui.narrate.button", &[message]),
                &ctx.tr(&format!("narration.button.state.{state}"), &[]),
            ]);
            out.add(ElementType::Title, title);
            let usage = format!("narration.button.usage.{usage}");
            out.add(ElementType::Usage, ctx.tr(&usage, &[]));
        }
        What::Slider { message, active } => {
            out.add(ElementType::Title, ctx.tr("gui.narrate.slider", &[message]));
            if *active {
                // AbstractSliderButton.setFocused: `canChangeValue` when the
                // focus came from the mouse or Tab.
                let key = if !focused {
                    "narration.slider.usage.hovered"
                } else if matches!(ctx.input, InputType::Mouse | InputType::KeyboardTab) {
                    "narration.slider.usage.focused"
                } else {
                    "narration.slider.usage.focused.keyboard_cannot_change_value"
                };
                out.add(ElementType::Usage, ctx.tr(key, &[]));
            }
        }
        What::Cycle {
            message,
            next,
            active,
        } => {
            out.add(ElementType::Title, ctx.tr("gui.narrate.button", &[message]));
            cycle_usage(out, next, *active);
        }
        What::NamedCycle {
            title,
            next,
            active,
        } => {
            out.add(ElementType::Title, title.clone());
            cycle_usage(out, next, *active);
        }
        What::Checkbox {
            message,
            selected,
            active,
        } => {
            out.add(ElementType::Title, ctx.tr("gui.narrate.button", &[message]));
            if *active {
                let key = match (focused, selected) {
                    (true, true) => "narration.checkbox.usage.focused.uncheck",
                    (true, false) => "narration.checkbox.usage.focused.check",
                    (false, true) => "narration.checkbox.usage.hovered.uncheck",
                    (false, false) => "narration.checkbox.usage.hovered.check",
                };
                out.add(ElementType::Usage, ctx.tr(key, &[]));
            }
        }
        What::EditBox { message, value, .. } => {
            out.add(
                ElementType::Title,
                ctx.tr("gui.narrate.editBox", &[message, value]),
            );
        }
        What::Text { message } => out.add(ElementType::Title, message.clone()),
        What::Recipe { item, more, grid } => {
            out.add(ElementType::Title, ctx.tr("narration.recipe", &[item]));
            if let Some((column, row)) = grid {
                out.add(
                    ElementType::Position,
                    ctx.tr(
                        "narration.recipe.grid_position",
                        &[&num(*column), &num(*row)],
                    ),
                );
            }
            let mut lines = vec![ctx.tr("narration.button.usage.hovered", &[])];
            if *more {
                lines.push(ctx.tr("narration.recipe.usage.more", &[]));
            }
            out.add_lines(ElementType::Usage, lines);
        }
        What::Slot { title, usage } => {
            out.add(ElementType::Title, title.clone());
            if let Some([when_focused, when_hovered]) = usage {
                let usage = if focused { when_focused } else { when_hovered };
                out.add(ElementType::Usage, usage.clone());
            }
        }
        What::List {
            kind,
            total,
            hovered,
            selected,
        } => {
            // ObjectSelectionList / TabNavigationBar.updateWidgetNarration:
            // the hovered row, else the selected one.
            let hovered = hovered.as_ref().filter(|_| !ctx.init);
            if let Some(row) = hovered.or(selected.as_ref()) {
                if *total > 1 {
                    let key = match kind {
                        ListKind::Object => "narrator.position.list",
                        ListKind::Tabs => "narrator.position.tab",
                    };
                    out.nest().add(
                        ElementType::Position,
                        ctx.tr(key, &[&num(row.index + 1), &num(*total)]),
                    );
                }
                match kind {
                    ListKind::Object => out.add(ElementType::Title, row.narration.clone()),
                    ListKind::Tabs => {
                        out.add(
                            ElementType::Title,
                            ctx.tr("gui.narrate.tab", &[&row.narration]),
                        );
                        if let Some(hint) = &row.hint {
                            out.add(ElementType::Hint, hint.clone());
                        }
                    }
                }
            }
            if focused {
                let key = match kind {
                    ListKind::Object => "narration.selection.usage",
                    ListKind::Tabs => "narration.tab_navigation.usage",
                };
                out.add(ElementType::Usage, ctx.tr(key, &[]));
            }
            return;
        }
        What::Group { .. } => {
            // RecipeBookComponent.updateNarration: its active widgets'
            // pick (no last one: a focused widget is always it), one in.
            let group = n.identity();
            let children: Vec<&Narratable> =
                ctx.children(group).filter(|c| c.is_active()).collect();
            let entries = ctx.priorities(&children);
            if let Some((i, _)) = find_narratable(&entries, None) {
                let ctx = Ctx {
                    tooltips: false,
                    ..*ctx
                };
                narrate(&mut out.nest(), children[i], &ctx, row_last);
            }
            return;
        }
        What::ContainerList {
            rows,
            hovered_row,
            columns,
        } => {
            // ContainerObjectSelectionList.updateWidgetNarration: the row
            // under the mouse for the mouse and the system, else the focused
            // one; its widget one level deeper, the row's position here.
            let list = n.identity();
            let hovered_row = hovered_row.filter(|_| !ctx.init);
            let row = match (out.trigger(), hovered_row) {
                (Trigger::Mouse | Trigger::System, Some(row)) => Some(row),
                _ => ctx
                    .children(list)
                    .find(|c| ctx.focused(c))
                    .and_then(|c| c.parent.map(|(_, row)| row)),
            };
            if let Some(row) = row {
                let children: Vec<&Narratable> = ctx
                    .children(list)
                    .filter(|c| c.parent == Some((list, row)))
                    .collect();
                narrate_row(&mut out.nest(), (list, row), &children, ctx, row_last);
                if *rows > 1 {
                    let position = match *columns {
                        None => ctx.tr("narrator.position.list", &[&num(row + 1), &num(*rows)]),
                        Some(columns) => ctx.tr(
                            "narrator.position.grid",
                            &[
                                &num(row % columns + 1),
                                &num(columns.min(*rows)),
                                &num(row / columns + 1),
                                &num(rows.div_ceil(columns)),
                            ],
                        ),
                    };
                    out.add(ElementType::Position, position);
                }
            }
            return;
        }
    }
    let hint = n.hint.clone().or_else(|| {
        (ctx.tooltips && ctx.hovered(n))
            .then(|| ctx.frame.tooltip.clone())
            .flatten()
    });
    if let Some(hint) = hint.filter(|h| !h.is_empty()) {
        out.add(ElementType::Hint, hint);
    }
}

/// `ContainerObjectSelectionList.Entry.updateNarration`: the row's widget
/// `findNarratableWidget` picks (inactive ones too), with its place in the row.
fn narrate_row(
    out: &mut Output<'_>,
    row: (u64, usize),
    children: &[&Narratable],
    ctx: &Ctx<'_>,
    row_last: &mut HashMap<(u64, usize), u64>,
) {
    let entries = ctx.priorities(children);
    let Some((i, priority)) = find_narratable(&entries, row_last.get(&row).copied()) else {
        return;
    };
    if priority.is_terminal() {
        row_last.insert(row, entries[i].0);
    }
    if children.len() > 1 {
        out.add(
            ElementType::Position,
            ctx.tr(
                "narrator.position.object_list",
                &[&num(i + 1), &num(children.len())],
            ),
        );
    }
    narrate(&mut out.nest(), children[i], ctx, row_last);
}

/// `Screen.runNarration`: what to say now (empty for nothing).
fn run(open: &mut Open, ctx: &Ctx<'_>, only_changed: bool, trigger: Trigger) -> String {
    let Open {
        state, row_last, ..
    } = open;
    let mut last = state.last_narratable;
    let said = state.run(only_changed, trigger, |out| {
        update_narration_state(out, ctx, &mut last, row_last);
    });
    state.last_narratable = last;
    said
}

impl ScreenNarrator {
    /// `Minecraft.getLastInputType`: widgets also use it for focused tooltips.
    pub fn input_type(&self) -> InputType {
        self.input
    }

    fn now(&self) -> i64 {
        self.clock
            .unwrap_or_else(|| self.epoch.elapsed().as_millis() as i64)
    }

    /// `Minecraft.setLastInputType`: the mouse's buttons, Tab and the arrows.
    /// Tab and the arrows move the focus off what a click focused.
    pub fn set_input(&mut self, input: InputType) {
        self.input = input;
        if input.is_keyboard() {
            self.click_focus = None;
        }
    }
    /// `MouseHandler.handleAccumulatedMovement`: `afterMouseMove`.
    pub fn mouse_moved(&mut self) {
        let now = self.now();
        if let Some(open) = &mut self.open {
            open.state.after_mouse_move(now);
        }
    }
    /// A scroll (`MouseHandler.onScroll`): `afterMouseAction`.
    pub fn mouse_action(&mut self) {
        let now = self.now();
        if let Some(open) = &mut self.open {
            open.state.after_mouse_action(now);
        }
    }
    /// A mouse button pressed at `cursor` (GUI pixels), before the screen
    /// takes it (`MouseHandler.onButton`): `afterMouseAction`, and a left
    /// click focuses the active widget under the mouse (a container list's
    /// row widget, else the list), as `mouseClicked` does. A click on nothing
    /// keeps the focus.
    pub fn mouse_pressed(&mut self, cursor: (f32, f32), left: bool) {
        if self.open.is_none() {
            return;
        }
        if left && let Some(key) = self.clicked(cursor) {
            self.click_focus = Some(key);
        }
        self.mouse_action();
    }
    fn clicked(&self, cursor: (f32, f32)) -> Option<u64> {
        let items = &self.frame.items;
        let top = items
            .iter()
            .find(|n| n.parent.is_none() && n.is_active() && contains(n.rect, cursor))?;
        let key = top.identity();
        if !matches!(top.what, What::ContainerList { .. }) {
            return Some(key);
        }
        let child = items.iter().find(|c| {
            c.parent.is_some_and(|(list, _)| list == key)
                && c.is_active()
                && contains(c.rect, cursor)
        });
        Some(child.map_or(key, Narratable::identity))
    }
    /// A key pressed before the screen takes it (`KeyboardHandler.keyPress`):
    /// `afterKeyboardAction`.
    pub fn keyboard_action(&mut self) {
        let now = self.now();
        if let Some(open) = &mut self.open {
            open.state.after_keyboard_action(now);
        }
    }
    /// `Screen.updateNarratorStatus(wasDisabled, trigger)`: once the narrator
    /// is turned on, the open screen is narrated two seconds later.
    pub fn status_changed(&mut self, was_disabled: bool, trigger: Trigger) {
        let now = self.now();
        match &mut self.open {
            Some(open) => open.state.after_status_change(now, was_disabled, trigger),
            None => self.pending_status = Some((now, was_disabled, trigger)),
        }
    }

    /// Once per event loop turn, after `widgets::end_frame`: switches the
    /// frames' recording with the narrator, reads the last drawn frame and
    /// says what is due (`Gui.update`'s `handleDelayedNarration`, `init`'s
    /// narration). `gui` is the GUI size, `cursor` the mouse in it,
    /// `pad_focus` the controller's focus ring.
    pub fn frame(&mut self, gui: (f32, f32), cursor: (f32, f32), pad_focus: Option<[f32; 4]>) {
        let active = horizon_narrator::is_active();
        for said in self.frame_with(active, gui, cursor, pad_focus, &translate) {
            horizon_narrator::say_system_now(&said);
        }
    }

    /// [`frame`](Self::frame) with the narrator there (`active`) or not: what
    /// to say. `Screen.shouldRunNarration` is `GameNarrator.isActive`, whether
    /// the narrator *can* speak, not its status: while it is off the screens'
    /// narration still runs and is marked said (`saySystemNow` drops it), so
    /// the click that turns it on in the options says only what it changed,
    /// 200 ms later, after the status announcement.
    fn frame_with(
        &mut self,
        active: bool,
        gui: (f32, f32),
        cursor: (f32, f32),
        pad_focus: Option<[f32; 4]>,
        tr: Translate<'_>,
    ) -> Vec<String> {
        if !active {
            if self.recording {
                widgets::set_narrating(false);
                self.recording = false;
                self.open = None;
                self.frame = Narration::default();
                self.adopt = None;
            }
            self.pending_status = None;
            self.started = true;
            return Vec::new();
        }
        let generation = widgets::generation();
        if !self.recording {
            widgets::set_narrating(true);
            self.recording = true;
            self.turned_on(generation);
            return Vec::new();
        }
        // A screen's `triggerImmediateNarration(true)` (a list refilled)
        // reads the frame drawn after it.
        let mut narrate_now = false;
        if generation != self.generation {
            self.generation = generation;
            self.frame = widgets::take_last_narration();
            narrate_now = widgets::take_narrate_now();
        }
        let now = self.now();
        let said = self.step(now, gui, cursor, pad_focus, narrate_now, tr);
        // The drawers work out what only a focused widget narrates for it.
        let clicked = self.click_focus.and_then(|key| {
            let items = &self.frame.items;
            items.iter().find(|n| n.identity() == key).map(|n| n.rect)
        });
        widgets::set_narration_focus(clicked.or(pad_focus));
        said
    }

    /// The frames record from the next one drawn, of `generation + 1`: at
    /// startup that is the first screen opening; later it is the screen open
    /// when the narrator came on.
    fn turned_on(&mut self, generation: u64) {
        self.generation = generation;
        self.adopt = self.started.then_some(generation + 1);
        self.started = true;
    }

    /// One turn over the frame read: the open screen's `init` when it is new
    /// or resized, its repeated narration and the narration due.
    fn step(
        &mut self,
        now: i64,
        gui: (f32, f32),
        cursor: (f32, f32),
        pad_focus: Option<[f32; 4]>,
        narrate_now: bool,
        tr: Translate<'_>,
    ) -> Vec<String> {
        let adopting = self.adopt.is_some_and(|g| self.generation >= g);
        let pending = if adopting {
            self.adopt = None;
            self.pending_status.take()
        } else {
            None
        };
        let Some(info) = &self.frame.screen else {
            self.open = None;
            return Vec::new();
        };
        let opened = self.open.as_ref().is_none_or(|o| o.id != info.id);
        let resized = !opened && self.open.as_ref().is_some_and(|o| o.gui != gui);
        if opened {
            // Minecraft.setScreen over no screen: `setLastInputType(NONE)`,
            // so a screen opened from the game is never a keyboard one.
            if self.open.is_none() && !adopting {
                self.input = InputType::None;
            }
            self.click_focus = None;
            self.open = Some(Open {
                id: info.id.clone(),
                gui,
                state: ScreenNarration::default(),
                row_last: HashMap::new(),
                last_repeat: now,
            });
        } else if resized && let Some(open) = &mut self.open {
            // init(width, height) again: rebuildWidgets and clearFocus.
            open.gui = gui;
            open.state.last_narratable = None;
            open.row_last.clear();
            self.click_focus = None;
        }
        let ctx = |init| Ctx {
            frame: &self.frame,
            info,
            cursor,
            click_focus: self.click_focus,
            pad_focus,
            input: self.input,
            init,
            tooltips: true,
            tr,
        };
        let Some(open) = &mut self.open else {
            return Vec::new();
        };
        let mut said = Vec::new();
        if opened || resized {
            // Screen.init: `triggerImmediateNarration(false)`, then the
            // suppression (until the next key for a keyboard user).
            let text = run(open, &ctx(true), false, Trigger::System);
            if adopting {
                if let Some((at, was_disabled, trigger)) = pending {
                    open.state.after_status_change(at, was_disabled, trigger);
                }
            } else {
                said.push(text);
                open.state.after_init(now, self.input.is_keyboard());
            }
        }
        if narrate_now
            || info
                .repeat_ms
                .is_some_and(|ms| now - open.last_repeat > i64::from(ms))
        {
            open.last_repeat = now;
            said.push(run(open, &ctx(false), true, Trigger::System));
        }
        if let Some(trigger) = open.state.due(now) {
            said.push(run(open, &ctx(false), true, trigger));
        }
        said.retain(|s| !s.is_empty());
        said
    }
}

#[cfg(test)]
mod tests;
