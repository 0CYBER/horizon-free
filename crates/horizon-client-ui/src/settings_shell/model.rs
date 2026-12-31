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
