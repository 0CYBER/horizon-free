//! Vanilla's keyboard focus navigation in Horizon's menus
//! (`Screen.keyPressed`, `ContainerEventHandler.nextFocusPath`, 26.3): Tab
//! and Shift+Tab step the focus in tab order, the arrows move it the way they
//! point, Enter, Space and keypad Enter press the focused widget
//! (`AbstractButton.keyPressed`), and a focused slider's left and right move
//! its value once Enter (or Tab) let them (`AbstractSliderButton.keyPressed`).
//! A focused text field is the screen's focus: those keys type into it.
//!
//! The focus lands on what the controller's focus mode reaches: the targets
//! each screen registers (`widgets::target_as`, docs/controllers.md). This
//! module is the pure part: which key does what, the tab order, the slider
//! rules. `pad_menu.rs` applies it in the game (it shares the controller's
//! focus), `startup_menu.rs` on the title shown while resources load.
use horizon_client::{
    gamepad::{self, Button, Rect},
    hud::{HudAtlas, HudBatch, rgba},
    widgets::{self, Kind, Target},
};
use winit::keyboard::KeyCode;

/// A navigation key, as `Screen.keyPressed` and the widgets read it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Nav {
    /// Tab (forward) or Shift+Tab (`FocusNavigationEvent.TabNavigation`).
    Tab { forward: bool },
    /// An arrow (`ArrowNavigation`), as the D-pad direction it steps.
    Arrow(Button),
    /// Enter, Space or keypad Enter (`InputWithModifiers.isSelection`).
    Select,
}

/// The navigation a key press is, if any.
pub(super) fn nav_of(key: KeyCode, shift: bool) -> Option<Nav> {
    Some(match key {
        KeyCode::Tab => Nav::Tab { forward: !shift },
        KeyCode::ArrowUp => Nav::Arrow(Button::DPadUp),
        KeyCode::ArrowDown => Nav::Arrow(Button::DPadDown),
        KeyCode::ArrowLeft => Nav::Arrow(Button::DPadLeft),
        KeyCode::ArrowRight => Nav::Arrow(Button::DPadRight),
        KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => Nav::Select,
        _ => return None,
    })
}

/// What a navigation key does on the screen as it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Act {
    /// The screen takes the key itself: a text field's caret, Enter on a
    /// list whose screen joins its selected row, nothing focused.
    Pass,
    /// Focus `targets[i]` (Tab, or an arrow from no focus).
    Focus(usize),
    /// Move the focus that way (the controller's step, which scrolls lists).
    Step(Button),
    /// Press the focused widget (a click on it).
    Press,
    /// Enter on a focused slider: whether the arrows change its value flips.
    ToggleSlider,
    /// Left (-1) or right (1) on a slider that can change: one step.
    Nudge(f32),
    /// Clear keyboard focus back to the editor (Tab past the only target,
    /// e.g. sign Done, returns to text editing).
    ClearFocus,
}

/// Where the screen is: what `act` reads besides the focus.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Context {
    /// The focused slider's arrows change its value (`canChangeValue`).
    pub slider_edit: bool,
    /// A text field has the keyboard (a click focused it): with nothing
    /// focused, its caret takes left and right, and Space and Enter belong to
    /// it rather than to the widget the keyboard focus was left on.
    pub typing: bool,
    /// The screen joins its list's selected row on Enter itself
    /// (`WorldListEntry.keyPressed`): a focused row passes Enter on.
    pub rows_take_enter: bool,
    /// The GUI size: an arrow from no focus starts at the screen's edge.
    pub gui: (f32, f32),
    /// Whether an editor overlay (book or sign) is active.
    pub editor: bool,
    /// The editor overlay takes text input (sign or book edit): false for
    /// book view/lectern.
    pub editor_editing: bool,
}

fn horizontal(button: Button) -> bool {
    matches!(button, Button::DPadLeft | Button::DPadRight)
}

/// What `nav` does, `focus` being the focused target (the one a click
/// focused counts) among `targets`.
pub(super) fn act(nav: Nav, focus: Option<Target>, targets: &[Target], ctx: Context) -> Act {
    // When an editor overlay is active, handle keyboard navigation specially
    // so arrows pass to the editor and Select presses/fields are filtered.
    if ctx.editor {
        return editor_act(nav, focus, targets, ctx);
    }
    match (nav, focus) {
        (Nav::Tab { forward }, _) => {
            tab_step(targets, focus.map(|t| t.rect), forward).map_or(Act::Pass, Act::Focus)
        }
        // EditBox.keyPressed takes left and right for its caret.
        (
            Nav::Arrow(b),
            Some(Target {
                kind: Kind::Field, ..
            }),
        ) if horizontal(b) => Act::Pass,
        (Nav::Arrow(b), None) if horizontal(b) && ctx.typing => Act::Pass,
        (
            Nav::Arrow(b),
            Some(Target {
                kind: Kind::Slider { .. },
                ..
            }),
        ) if horizontal(b) && ctx.slider_edit => {
            Act::Nudge(if b == Button::DPadLeft { -1.0 } else { 1.0 })
        }
        (Nav::Arrow(b), Some(_)) => Act::Step(b),
        // No focus: from the screen's edge behind the arrow
        // (`getBorderForArrowNavigation(direction.getOpposite())`).
        (Nav::Arrow(b), None) => {
            let rects: Vec<Rect> = targets.iter().map(|t| t.rect).collect();
            gamepad::focus_step_rect(edge(ctx.gui, b), b, &rects).map_or(Act::Pass, Act::Focus)
        }
        // A focused `EditBox` is the screen's focus (`Screen.setFocused`), so
        // Space and Enter are the box's `charTyped` (a space, say) — never a
        // press of the widget the keyboard's focus was left on from before
        // (`AbstractButton.keyPressed` only hears the focused widget).
        (Nav::Select, _) if ctx.typing => Act::Pass,
        (Nav::Select, None) => Act::Pass,
        (Nav::Select, Some(t)) => match t.kind {
            Kind::Field => Act::Pass,
            Kind::Row if ctx.rows_take_enter => Act::Pass,
            Kind::Slider { .. } => Act::ToggleSlider,
            _ => Act::Press,
        },
    }
}

/// Editor overlay handling: when an editor (book or sign) is active,
/// arrow keys pass to the editor when focus is None/Field, and step focus
/// when a non-field widget (e.g. Button) is focused. Select presses the
/// focused button, passes on Field/none (typing, sign newline, book enter).
fn editor_act(nav: Nav, focus: Option<Target>, targets: &[Target], ctx: Context) -> Act {
    match (nav, focus) {
        (Nav::Tab { forward }, _) => match tab_step(targets, focus.map(|t| t.rect), forward) {
            // Tab from the only keyboard target (sign Done) clears focus
            // back to text editing instead of landing on Done again.
            Some(i) if focus.is_some_and(|f| same(targets[i].rect, f.rect)) => Act::ClearFocus,
            Some(i) => Act::Focus(i),
            None => Act::Pass,
        },
        (Nav::Arrow(_), Some(t)) if matches!(t.kind, Kind::Field) => Act::Pass,
        (Nav::Arrow(b), Some(_)) => Act::Step(b),
        (Nav::Arrow(_), None) if ctx.editor_editing => Act::Pass,
        (Nav::Arrow(b), None) => {
            let rects: Vec<Rect> = targets.iter().map(|t| t.rect).collect();
            gamepad::focus_step_rect(edge(ctx.gui, b), b, &rects).map_or(Act::Pass, Act::Focus)
        }
        (Nav::Select, _) if ctx.typing => Act::Pass,
        (Nav::Select, None) => Act::Pass,
        (Nav::Select, Some(t)) => match t.kind {
            Kind::Field => Act::Pass,
            Kind::Row if ctx.rows_take_enter => Act::Pass,
            Kind::Slider { .. } => Act::ToggleSlider,
            _ => Act::Press,
        },
    }
}

/// The strip just outside the screen on the side an arrow comes from.
fn edge((w, h): (f32, f32), button: Button) -> Rect {
    match button {
        Button::DPadUp => [0.0, h, w, 1.0],
        Button::DPadLeft => [w, 0.0, 1.0, h],
        Button::DPadRight => [-1.0, 0.0, 1.0, h],
        _ => [0.0, -1.0, w, 1.0],
    }
}

/// Whether the screen still gets the key after `act`. `Screen.keyPressed`
/// moves the focus on Tab or an arrow and returns false, so a container
/// screen goes on to `checkHotbarKeyPressed` (`AbstractContainerScreen
/// .keyPressed`): Tab bound to the off hand both moves the focus and swaps.
/// Horizon's other screens handle these keys themselves, so only containers
/// pass them on.
pub(super) fn passes_on(act: Act, container: bool) -> bool {
    container && matches!(act, Act::Focus(_) | Act::Step(_))
}

/// `AbstractSliderButton.setFocused`: the arrows change a slider's value
/// when the focus came from the mouse or Tab, not from an arrow.
pub(super) fn slider_edit_on_focus(nav: Nav) -> bool {
    matches!(nav, Nav::Tab { .. })
}

fn same(a: Rect, b: Rect) -> bool {
    a.iter().zip(b).all(|(p, q)| (p - q).abs() < 0.5)
}

/// The tab order (`children()` sorted by `getTabOrderGroup`): the order
/// vanilla added the widgets in, which its layouts do row by row. Horizon
/// has no widget tree (a screen registers buttons and other targets
/// separately), so this is reading order: top to bottom, then left to right,
/// ties in the order they were drawn.
pub(super) fn tab_order(targets: &[Target]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..targets.len()).collect();
    let key = |t: &Target| (t.rect[1].round() as i32, t.rect[0].round() as i32);
    order.sort_by_key(|&i| key(&targets[i]));
    order
}

/// Tab or Shift+Tab from `from` (none focused: from the start or the end),
/// wrapping as `Screen.keyPressed` does (no next one: `clearFocus`, then
/// again). A list's rows are one stop, as vanilla's list is one widget: Tab
/// enters it on its first row (Shift+Tab on its last) and leaves it at once.
pub(super) fn tab_step(targets: &[Target], from: Option<Rect>, forward: bool) -> Option<usize> {
    // The stops in tab order: a run of rows is one.
    let mut stops: Vec<Vec<usize>> = Vec::new();
    for i in tab_order(targets) {
        let row = targets[i].kind == Kind::Row;
        match stops.last_mut() {
            Some(stop) if row && targets[stop[0]].kind == Kind::Row => stop.push(i),
            _ => stops.push(vec![i]),
        }
    }
    if stops.is_empty() {
        return None;
    }
    let at = from.and_then(|r| {
        stops
            .iter()
            .position(|s| s.iter().any(|&i| same(targets[i].rect, r)))
    });
    let n = stops.len();
    let next = match at {
        Some(k) if forward => (k + 1) % n,
        Some(k) => (k + n - 1) % n,
        None if forward => 0,
        None => n - 1,
    };
    let stop = &stops[next];
    Some(if forward {
        stop[0]
    } else {
        stop[stop.len() - 1]
    })
}

/// What the last drawn frame's screen can focus: its enabled buttons and
/// every target it registered (sliders, fields, rows, slots...).
pub(super) fn drawn_targets() -> Vec<Target> {
    widgets::with_last_focus(|labels, registered| {
        let mut targets = Vec::with_capacity(labels.len() + registered.len());
        for w in labels {
            if w.enabled && w.kind == Kind::Button {
                targets.push(Target {
                    rect: [w.x, w.y, w.w, w.h],
                    kind: Kind::Button,
                });
            }
        }
        for &(t, _) in registered {
            // A registered kind takes precedence without changing the button's tab order.
            if let Some(same) = targets.iter_mut().find(|o| o.rect == t.rect) {
                same.kind = t.kind;
            } else {
                targets.push(t);
            }
        }
        targets
    })
}

/// The targets inside the GUI (`gui`: its size in GUI pixels).
pub(super) fn on_screen(mut targets: Vec<Target>, (w, h): (f32, f32)) -> Vec<Target> {
    let (w, h) = (w + 0.5, h + 0.5);
    targets.retain(|t| {
        let [x, y, tw, th] = t.rect;
        x >= -0.5 && y >= -0.5 && x + tw <= w && y + th <= h
    });
    targets
}

/// Which targets the keyboard reaches: widgets always; slots and tabs only
/// where the caller opts in (the creative grid and tabs, an open recipe
/// book's tabs), as 26.4's keyboard reaches them. Vanilla 26.3 focuses
/// widgets only, never an inventory's slots or tabs.
pub(super) fn keyboard_targets(targets: Vec<Target>, slots: bool, tabs: bool) -> Vec<Target> {
    targets
        .into_iter()
        .filter(|t| match t.kind {
            Kind::Slot => slots,
            Kind::Tab(_) => tabs,
            _ => true,
        })
        .collect()
}

/// The focus in a newly drawn frame: the same widget, or one the screen
/// moved a little (a list scrolled); else the screen changed and the focus
/// starts again on the first widget (`Screen.setInitialFocus` after a key).
pub(super) fn follow(focus: Target, targets: &[Target]) -> Option<Target> {
    let rects: Vec<Rect> = targets.iter().map(|t| t.rect).collect();
    gamepad::refind(focus.rect, &rects, 12.0)
        .or_else(|| tab_step(targets, None, true))
        .map(|i| targets[i])
}

/// Where a click focuses a text field with its caret at the end of the
/// text, as Tab leaves it (`EditBox.setFocused` keeps the cursor, which
/// `setValue` put at the end): the box's right end.
pub(super) fn field_click(rect: Rect) -> (f32, f32) {
    let [x, y, w, h] = rect;
    (x + w - 2.0, y + h / 2.0)
}

/// Vanilla's focus look for what has no highlighted sprite: the white
/// one-pixel outline of a focused list's selection
/// (`AbstractSelectionList`) and of a focused `EditBox`. Buttons, sliders
/// and tabs show their highlighted sprite, drawn under the hidden pointer.
/// Around the rectangle the screen gave the outline (`widgets::outlined_by`), if any.
pub(super) fn draw_outline(atlas: &HudAtlas, batch: &mut HudBatch, focus: Target) {
    if matches!(focus.kind, Kind::Row | Kind::Field) {
        draw_white_outline(atlas, batch, widgets::last_outline(focus.rect));
    }
}

pub(super) fn draw_white_outline(atlas: &HudAtlas, batch: &mut HudBatch, [x, y, w, h]: Rect) {
    let white = rgba(255, 255, 255, 255);
    batch.fill(atlas, x, y, w, 1.0, white);
    batch.fill(atlas, x, y + h - 1.0, w, 1.0, white);
    batch.fill(atlas, x, y, 1.0, h, white);
    batch.fill(atlas, x + w - 1.0, y, 1.0, h, white);
}

pub(super) fn editor_typing_allowed(keyboard: bool, focus: Option<Kind>) -> bool {
    // Without keyboard navigation (pad or on-screen keyboard), typing is
    // always allowed. With it, a focused button takes Space and Enter, so
    // typing is allowed only when focus is not on a Button.
    !keyboard || !matches!(focus, Some(Kind::Button))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button(x: f32, y: f32) -> Target {
        Target {
            rect: [x, y, 98.0, 20.0],
            kind: Kind::Button,
        }
    }
    #[test]
    fn focus_follows_each_seats_published_frame_and_registered_kind() {
        let previous = widgets::take();
        let top = button(0.0, 0.0);
        let below = button(0.0, 22.0);
        widgets::record("Top", top.rect, true);
        widgets::record("Below", below.rect, true);
        widgets::record("Disabled", button(0.0, 44.0).rect, false);
        widgets::target_as(top.rect, Kind::Row);
        widgets::target_as(top.rect, Kind::Field);
        widgets::end_frame(1);
        let host = drawn_targets();
        let first = Target {
            kind: Kind::Field,
            ..top
        };
        assert_eq!(host, [first, below]);

        widgets::record("Pending", below.rect, true);
        let saved = widgets::take();
        widgets::record("Guest", top.rect, true);
        widgets::end_frame(1);
        assert_eq!(drawn_targets(), [top]);
        let guest = widgets::take();
        widgets::put(saved);
        widgets::end_frame(1);
        assert_eq!(widgets::generation(), 1);
        assert_eq!(drawn_targets(), host);
        widgets::end_frame(2);
        assert_eq!(drawn_targets(), [below]);
        widgets::record("Covered", below.rect, true);
        widgets::cover_frame();
        widgets::record("Popup", top.rect, true);
        widgets::end_frame(3);
        assert_eq!(drawn_targets(), [top]);
        widgets::end_frame(4);
        assert!(drawn_targets().is_empty());
        widgets::put(guest);
        assert_eq!(drawn_targets(), [top]);
        widgets::put(previous);
    }

    fn row(y: f32) -> Target {
        Target {
            rect: [100.0, y, 220.0, 36.0],
            kind: Kind::Row,
        }
    }
    fn slider() -> Target {
        Target {
            rect: [0.0, 0.0, 150.0, 20.0],
            kind: Kind::Slider {
                value: 0.5,
                track: [4.0, 142.0],
            },
        }
    }
    fn field() -> Target {
        Target {
            rect: [0.0, 0.0, 200.0, 20.0],
            kind: Kind::Field,
        }
    }
    const CTX: Context = Context {
        slider_edit: false,
        typing: false,
        rows_take_enter: false,
        gui: (427.0, 240.0),
        editor: false,
        editor_editing: false,
    };

    #[test]
    fn keys_map_to_vanillas_navigation() {
        assert_eq!(
            nav_of(KeyCode::Tab, false),
            Some(Nav::Tab { forward: true })
        );
        assert_eq!(
            nav_of(KeyCode::Tab, true),
            Some(Nav::Tab { forward: false })
        );
        assert_eq!(
            nav_of(KeyCode::ArrowUp, false),
            Some(Nav::Arrow(Button::DPadUp))
        );
        assert_eq!(
            nav_of(KeyCode::ArrowRight, true),
            Some(Nav::Arrow(Button::DPadRight))
        );
        // isSelection: Enter (40), Space (44), keypad Enter (88).
        for key in [KeyCode::Enter, KeyCode::Space, KeyCode::NumpadEnter] {
            assert_eq!(nav_of(key, false), Some(Nav::Select));
        }
        assert_eq!(nav_of(KeyCode::KeyA, false), None);
        assert_eq!(nav_of(KeyCode::Escape, false), None);
    }

    /// Tab bound to key.swapOffhand in an inventory: the focus moves and the
    /// screen still checks its hotbar keys; a press stays the widget's.
    #[test]
    fn containers_still_get_tab_and_arrows_after_the_focus_moves() {
        assert!(passes_on(Act::Focus(0), true));
        assert!(passes_on(Act::Step(Button::DPadDown), true));
        assert!(!passes_on(Act::Press, true));
        assert!(!passes_on(Act::ToggleSlider, true));
        assert!(!passes_on(Act::Nudge(1.0), true));
        assert!(!passes_on(Act::Focus(0), false));
        assert!(!passes_on(Act::Step(Button::DPadDown), false));
    }

    /// The title screen's rows (TitleScreen.init's add order).
    #[test]
    fn tab_order_reads_rows_top_to_bottom_then_left_to_right() {
        let targets = [
            button(164.0, 108.0), // Options
            button(266.0, 108.0), // Quit
            button(164.0, 60.0),  // Singleplayer
            Target {
                rect: [140.0, 84.0, 20.0, 20.0],
                kind: Kind::Button,
            }, // Friends
            button(164.0, 84.0),  // Realms
        ];
        assert_eq!(tab_order(&targets), vec![2, 3, 4, 0, 1]);
    }

    #[test]
    fn tab_wraps_both_ways_and_starts_at_either_end() {
        let targets = [button(0.0, 0.0), button(0.0, 30.0), button(0.0, 60.0)];
        assert_eq!(tab_step(&targets, None, true), Some(0));
        assert_eq!(tab_step(&targets, None, false), Some(2));
        assert_eq!(tab_step(&targets, Some(targets[0].rect), true), Some(1));
        assert_eq!(tab_step(&targets, Some(targets[2].rect), true), Some(0));
        assert_eq!(tab_step(&targets, Some(targets[0].rect), false), Some(2));
        // A rect no longer there: from the start.
        assert_eq!(tab_step(&targets, Some([9.0; 4]), true), Some(0));
        assert_eq!(tab_step(&[], None, true), None);
    }

    #[test]
    fn a_lists_rows_are_one_tab_stop() {
        let search = field();
        let targets = [search, row(40.0), row(76.0), row(112.0), button(0.0, 200.0)];
        // Into the list on its first row, then out of it.
        assert_eq!(tab_step(&targets, Some(search.rect), true), Some(1));
        assert_eq!(tab_step(&targets, Some(targets[2].rect), true), Some(4));
        // Backwards: in on the last row, out to the search box.
        assert_eq!(tab_step(&targets, Some(targets[4].rect), false), Some(3));
        assert_eq!(tab_step(&targets, Some(targets[1].rect), false), Some(0));
    }

    #[test]
    fn select_presses_buttons_and_toggles_sliders() {
        let b = button(0.0, 0.0);
        assert_eq!(act(Nav::Select, Some(b), &[b], CTX), Act::Press);
        let s = slider();
        assert_eq!(act(Nav::Select, Some(s), &[s], CTX), Act::ToggleSlider);
        // Nothing focused: the screen's own Enter (a world list joins).
        assert_eq!(act(Nav::Select, None, &[b], CTX), Act::Pass);
        let f = field();
        assert_eq!(act(Nav::Select, Some(f), &[f], CTX), Act::Pass);
        let r = row(40.0);
        assert_eq!(act(Nav::Select, Some(r), &[r], CTX), Act::Press);
        let joins = Context {
            rows_take_enter: true,
            ..CTX
        };
        assert_eq!(act(Nav::Select, Some(r), &[r], joins), Act::Pass);
    }

    /// A focused text field is the screen's focus: Space types a space into
    /// it, and neither it nor Enter presses the widget the keyboard's focus
    /// was left on (the Create World tab a keyboard player tabbed to, say).
    #[test]
    fn a_focused_text_field_keeps_space_and_enter_for_typing() {
        let b = button(0.0, 40.0);
        let f = field();
        let targets = [f, b];
        let typing = Context {
            typing: true,
            ..CTX
        };
        assert_eq!(act(Nav::Select, Some(b), &targets, typing), Act::Pass);
        assert_eq!(act(Nav::Select, Some(f), &targets, typing), Act::Pass);
        // The same widget still takes them when no field has the focus.
        assert_eq!(act(Nav::Select, Some(b), &targets, CTX), Act::Press);
    }

    /// AbstractSliderButton.keyPressed and setFocused.
    #[test]
    fn slider_arrows_change_the_value_only_once_allowed() {
        let s = slider();
        let left = Nav::Arrow(Button::DPadLeft);
        let right = Nav::Arrow(Button::DPadRight);
        assert_eq!(
            act(left, Some(s), &[s], CTX),
            Act::Step(Button::DPadLeft),
            "focused by an arrow: left moves the focus"
        );
        let edit = Context {
            slider_edit: true,
            ..CTX
        };
        assert_eq!(act(left, Some(s), &[s], edit), Act::Nudge(-1.0));
        assert_eq!(act(right, Some(s), &[s], edit), Act::Nudge(1.0));
        // Up and down always move the focus.
        assert_eq!(
            act(Nav::Arrow(Button::DPadDown), Some(s), &[s], edit),
            Act::Step(Button::DPadDown)
        );
        assert!(slider_edit_on_focus(Nav::Tab { forward: true }));
        assert!(slider_edit_on_focus(Nav::Tab { forward: false }));
        assert!(!slider_edit_on_focus(Nav::Arrow(Button::DPadDown)));
    }

    /// EditBox.keyPressed consumes left and right, not Tab, up or down.
    #[test]
    fn a_text_field_keeps_left_and_right() {
        let f = field();
        let b = button(0.0, 40.0);
        let targets = [f, b];
        for b in [Button::DPadLeft, Button::DPadRight] {
            assert_eq!(act(Nav::Arrow(b), Some(f), &targets, CTX), Act::Pass);
        }
        assert_eq!(
            act(Nav::Arrow(Button::DPadDown), Some(f), &targets, CTX),
            Act::Step(Button::DPadDown)
        );
        assert_eq!(
            act(Nav::Tab { forward: true }, Some(f), &targets, CTX),
            Act::Focus(1)
        );
        // A field a click focused (no keyboard focus) keeps them too.
        let typing = Context {
            typing: true,
            ..CTX
        };
        assert_eq!(
            act(Nav::Arrow(Button::DPadLeft), None, &targets, typing),
            Act::Pass
        );
    }

    #[test]
    fn an_arrow_from_no_focus_starts_at_the_screens_edge() {
        let targets = [
            button(164.0, 60.0),
            button(164.0, 84.0),
            button(10.0, 200.0),
        ];
        let down = act(Nav::Arrow(Button::DPadDown), None, &targets, CTX);
        assert_eq!(down, Act::Focus(0));
        let up = act(Nav::Arrow(Button::DPadUp), None, &targets, CTX);
        assert_eq!(up, Act::Focus(2));
        let right = act(Nav::Arrow(Button::DPadRight), None, &targets, CTX);
        assert_eq!(right, Act::Focus(2));
    }

    #[test]
    fn the_keyboard_skips_slots_and_inventory_tabs() {
        let slot = Target {
            rect: [0.0, 0.0, 16.0, 16.0],
            kind: Kind::Slot,
        };
        let tab = Target {
            rect: [0.0, 0.0, 26.0, 32.0],
            kind: Kind::Tab(false),
        };
        let b = button(0.0, 0.0);
        assert_eq!(keyboard_targets(vec![slot, tab, b], false, false), vec![b]);
        assert_eq!(
            keyboard_targets(vec![slot, tab, b], false, true),
            vec![tab, b]
        );
        assert_eq!(
            keyboard_targets(vec![slot, tab, b], true, true),
            vec![slot, tab, b]
        );
    }

    #[test]
    fn focus_follows_its_widget_or_starts_again() {
        let a = button(0.0, 0.0);
        let moved = button(0.0, 4.0);
        let far = button(200.0, 100.0);
        assert_eq!(follow(a, &[far, moved]), Some(moved));
        // Gone (another screen): the first in tab order.
        let first = button(0.0, 50.0);
        assert_eq!(follow(a, &[far, first]), Some(first));
        assert_eq!(follow(a, &[]), None);
    }

    #[test]
    fn a_field_is_clicked_at_its_end() {
        assert_eq!(field_click([10.0, 20.0, 200.0, 20.0]), (208.0, 30.0));
    }

    /// Editor overlay act tests.
    #[test]
    fn editor_act_tab_steps() {
        let b = button(0.0, 0.0);
        let targets = [b];
        let ctx = Context {
            editor: true,
            editor_editing: true,
            ..CTX
        };
        // Tab forward from no focus lands on first target
        assert_eq!(
            act(Nav::Tab { forward: true }, None, &targets, ctx),
            Act::Focus(0)
        );
        // Tab backward from first goes to last (wraps)
        assert_eq!(
            act(Nav::Tab { forward: false }, None, &targets, ctx),
            Act::Focus(0)
        );
    }

    #[test]
    fn editor_act_arrows_pass_none_field() {
        let f = field();
        let b = button(0.0, 0.0);
        let targets = [f, b];
        let ctx = Context {
            editor: true,
            editor_editing: true,
            ..CTX
        };
        // Arrow with Field focus passes
        assert_eq!(
            act(Nav::Arrow(Button::DPadRight), Some(f), &targets, ctx),
            Act::Pass
        );
        // Arrow with None focus passes (editor owns arrows)
        assert_eq!(
            act(Nav::Arrow(Button::DPadRight), None, &targets, ctx),
            Act::Pass
        );
        // Arrow with Button focus steps
        assert_eq!(
            act(Nav::Arrow(Button::DPadRight), Some(b), &targets, ctx),
            Act::Step(Button::DPadRight)
        );
    }

    #[test]
    fn editor_act_select_press_button_pass_field_none() {
        let b = button(0.0, 0.0);
        let f = field();
        let targets = [b, f];
        let ctx = Context {
            editor: true,
            editor_editing: true,
            ..CTX
        };
        // Select presses button when focused
        assert_eq!(act(Nav::Select, Some(b), &targets, ctx), Act::Press);
        // Select passes on Field
        assert_eq!(act(Nav::Select, Some(f), &targets, ctx), Act::Pass);
        // Select passes with no focus
        assert_eq!(act(Nav::Select, None, &targets, ctx), Act::Pass);
    }

    #[test]
    fn editor_view_arrow_from_no_focus_starts_at_edge_but_editing_passes() {
        let targets = [
            button(164.0, 60.0),
            button(164.0, 84.0),
            button(10.0, 200.0),
        ];
        let view = Context {
            editor: true,
            editor_editing: false,
            ..CTX
        };
        assert_eq!(
            act(Nav::Arrow(Button::DPadDown), None, &targets, view),
            Act::Focus(0)
        );
        assert_eq!(
            act(Nav::Arrow(Button::DPadUp), None, &targets, view),
            Act::Focus(2)
        );
        assert_eq!(
            act(Nav::Arrow(Button::DPadRight), None, &targets, view),
            Act::Focus(2)
        );
        let editing = Context {
            editor: true,
            editor_editing: true,
            ..CTX
        };
        for b in [
            Button::DPadDown,
            Button::DPadUp,
            Button::DPadLeft,
            Button::DPadRight,
        ] {
            assert_eq!(act(Nav::Arrow(b), None, &targets, editing), Act::Pass);
        }
    }
}

/// Book screen target tab orders.
#[cfg(test)]
mod book_target_tests {
    use super::*;
    use horizon_client::widgets::Kind;

    fn signing_back() -> Target {
        Target {
            rect: [0.0, 196.0, 98.0, 20.0],
            kind: Kind::Button,
        }
    }
    fn signing_cancel() -> Target {
        Target {
            rect: [98.0, 196.0, 98.0, 20.0],
            kind: Kind::Button,
        }
    }
    fn page_back() -> Target {
        Target {
            rect: [43.0, 157.0, 23.0, 13.0],
            kind: Kind::Button,
        }
    }
    fn page_forward() -> Target {
        Target {
            rect: [116.0, 157.0, 23.0, 13.0],
            kind: Kind::Button,
        }
    }
    fn done_target() -> Target {
        Target {
            rect: [98.0, 196.0, 98.0, 20.0],
            kind: Kind::Button,
        }
    }
    fn wide_done_target() -> Target {
        Target {
            rect: [0.0, 196.0, 200.0, 20.0],
            kind: Kind::Button,
        }
    }
    fn field_target() -> Target {
        Target {
            rect: [0.0, 0.0, 200.0, 20.0],
            kind: Kind::Field,
        }
    }

    /// Signing screen: Tab order is title field, Sign, Cancel.
    /// After removing duplicate field targets, only the BOOK_TEXT field exists
    /// at the top, then the button targets.
    #[test]
    fn signing_screen_tab_order() {
        // Title field (BOOK_TEXT at top) then buttons
        let targets = [field_target(), signing_back(), signing_cancel()];
        assert_eq!(tab_order(&targets), [0, 1, 2]);
        // Tab forward cycles through all targets
        assert_eq!(tab_step(&targets, None, true), Some(0));
        assert_eq!(tab_step(&targets, None, false), Some(2));
        // Wraps around
        assert_eq!(tab_step(&targets, Some(targets[2].rect), true), Some(0));
        assert_eq!(tab_step(&targets, Some(targets[0].rect), false), Some(2));
    }

    /// Edit screen (pages): Tab order is page field, page back, page forward,
    /// Sign, Done. Back target only when page > 0, forward always.
    #[test]
    fn edit_screen_tab_order() {
        let targets = [
            field_target(), // page edit field (y=0)
            page_back(),    // back: only when page > 0 (y=157)
            page_forward(), // forward: always (y=157)
            signing_back(), // Sign button (y=196)
            done_target(),  // Done button (y=196)
        ];
        assert_eq!(tab_order(&targets), [0, 1, 2, 3, 4]);
        // Tab forward from field goes to first button
        assert_eq!(tab_step(&targets, None, true), Some(0));
        // Tab backward from last button goes to field
        assert_eq!(tab_step(&targets, None, false), Some(4));
    }

    /// View screen (non-lectern): Tab order is page back, page forward,
    /// Done (wide). Back only when page > 0, forward only when not last.
    #[test]
    fn view_screen_tab_order() {
        let targets = [
            page_back(),        // back: only when page > 0 (y=157)
            page_forward(),     // forward: only when not last (y=157)
            wide_done_target(), // wide Done (y=196)
        ];
        assert_eq!(tab_order(&targets), [0, 1, 2]);
    }

    #[test]
    fn editor_tab_past_only_target_clears_focus() {
        let done = done_target();
        let ctx = Context {
            slider_edit: false,
            typing: false,
            rows_take_enter: false,
            gui: (427.0, 240.0),
            editor: true,
            editor_editing: true,
        };
        assert_eq!(
            act(Nav::Tab { forward: true }, Some(done), &[done], ctx),
            Act::ClearFocus
        );
        assert_eq!(
            act(Nav::Tab { forward: false }, Some(done), &[done], ctx),
            Act::ClearFocus
        );
        assert_eq!(
            act(Nav::Tab { forward: true }, None, &[done], ctx),
            Act::Focus(0)
        );
    }

    #[test]
    fn editor_typing_allowed_cases() {
        // Define targets inline without using helper functions
        let field = Target {
            rect: [0.0, 0.0, 200.0, 20.0],
            kind: Kind::Field,
        };
        let button = Target {
            rect: [0.0, 0.0, 98.0, 20.0],
            kind: Kind::Button,
        };
        let row = Target {
            rect: [0.0, 0.0, 200.0, 36.0],
            kind: Kind::Row,
        };
        // No keyboard navigation: typing allowed regardless of focus
        assert!(editor_typing_allowed(false, None));
        assert!(editor_typing_allowed(false, Some(field.kind)));
        assert!(editor_typing_allowed(false, Some(button.kind)));
        // Keyboard navigation: typing allowed when focus is not on a Button
        assert!(editor_typing_allowed(true, None));
        assert!(editor_typing_allowed(true, Some(field.kind)));
        assert!(!editor_typing_allowed(true, Some(button.kind)));
        // Focus on Row allows typing
        assert!(editor_typing_allowed(true, Some(row.kind)));
    }
}
