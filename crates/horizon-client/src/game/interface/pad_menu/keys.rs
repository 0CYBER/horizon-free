//! The keyboard drives a menu's focus: the arrow keys, Tab and Enter step and press the
//! targets the screen registered, with the same focus the controller uses (a pure move out of
//! `pad_menu.rs`, the keyboard-focus half; docs/controllers.md).
use super::super::event_loop::EventLoopCtl;
use super::super::{
    Game, Screen,
    key_focus::{self, Act},
};
use horizon_client::{
    gamepad::Rect,
    keybinds,
    screen_narrator::InputType,
    widgets::{self, Kind, Target},
};
use mod_api::{ScreenAction, ScreenActionSource};
use winit::{
    event::{DeviceId, ElementState, MouseButton, WindowEvent},
    keyboard::KeyCode,
};

impl Game<'_> {
    /// The keyboard drives the open menu's focus.
    pub(in crate::game) fn key_focus_driving(&self) -> bool {
        self.pad.menu.keyboard && self.key_focus_screen()
    }

    /// A pointer event the keyboard sends (a press, the hidden pointer on
    /// the focused widget) is being handled: the screen's narration doesn't
    /// take it for the mouse (`InputType` stays the keyboard's).
    pub(in crate::game) fn key_focus_quiet(&self) -> bool {
        self.pad.menu.synthetic && self.pad.menu.keyboard
    }

    /// The screen keeps the navigation keys for itself: typing in chat (Tab
    /// completes a command), a sign, a book, the creative, recipe-book and
    /// mods searches, the anvil's name, a command block, a dialog, a key or
    /// button being bound, the credits, the on-screen keyboard.
    fn key_focus_blocked(&self) -> bool {
        if self.active_editor_overlay().is_some() {
            return self.pad_keyboard_captures();
        }
        let playing_screen = |screen| self.title.is_none() && self.screen == screen;
        self.pad_keyboard_captures()
            || playing_screen(Screen::Chat)
            || (playing_screen(Screen::Creative) && self.creative_screen.tab().search)
            || self.mod_browser_typing()
            || self.station_typing()
            || self.screen == Screen::CommandBlock
            || self.screen == Screen::Win
            || self.dialog_open()
            || (self.screen == Screen::Options
                && (self.options_waiting_for_key()
                    || self.ui.options.selected_pad_action.is_some()))
    }

    /// `Screen.clearFocus`, which `Gui.setScreen` runs on the screen it takes
    /// down: the keyboard's focus belongs to that screen. A key bound to the
    /// container's own close key can move the focus and close the screen in
    /// one press (Tab bound to the inventory), and vanilla clears the focus
    /// before the next frame, so nothing stays highlighted.
    pub(in crate::game) fn pad_clear_focus(&mut self) {
        self.pad.menu.clear_focus();
    }

    /// A key pressed in a menu, before the screen takes it
    /// (`Screen.keyPressed`): Tab, Shift+Tab and the arrows move the focus,
    /// Enter, Space and keypad Enter press the focused widget; the focused
    /// widget's own keys come first (a text field's caret, a slider's
    /// value). Whether the key was used; when not, the screen has it (a
    /// container also has Tab and the arrows once they moved the focus).
    pub(in crate::game) fn key_focus_key(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        key: KeyCode,
    ) -> bool {
        // The title owns configuration Ctrl+Tab and the Players list's navigation.
        // Do not leave the generic ring or a queued nudge on the previous widget.
        if self.title_input_active()
            && self.screen != Screen::Options
            && key == KeyCode::Tab
            && self.has_control_down_with_quirk()
        {
            self.pad_clear_focus();
            return false;
        }
        if self
            .title
            .as_ref()
            .is_some_and(|t| t.players_owns_keyboard())
        {
            self.pad_clear_focus();
            return false;
        }
        if self
            .title
            .as_ref()
            .is_some_and(|t| matches!(t.mode, horizon_client::title::Mode::MissingMods { .. }))
        {
            return false;
        }
        let nav = key_focus::nav_of(key, self.has_shift_down());
        if nav.is_none() && key != KeyCode::Escape {
            return false;
        }
        // Tab closes the recipe book's alternatives overlay, as Escape does
        // (26.4); the focus starts again on the book's widgets next frame.
        // A dialog takes Tab: the overlay behind it is closed when it is
        // reached again, not by the key the dialog needs.
        if matches!(nav, Some(key_focus::Nav::Tab { .. }))
            && self.recipe_overlay_open()
            && !self.dialog_open()
        {
            self.close_recipe_overlay();
            return true;
        }
        if !self.key_focus_screen() || self.key_focus_blocked() {
            return false;
        }
        let action = match nav {
            Some(key_focus::Nav::Tab { forward }) => Some(ScreenAction::FocusNext { forward }),
            Some(key_focus::Nav::Arrow(button)) => super::navigation_action(button),
            Some(key_focus::Nav::Select) => Some(ScreenAction::Activate),
            None if key == KeyCode::Escape => Some(ScreenAction::Back),
            None => None,
        };
        if action.is_some_and(|action| {
            self.screen_action_canceled(action, ScreenActionSource::Keyboard, || {
                // As below: without a keyboard or controller focus, the keys act on what a
                // click focused, so that is the widget the action reaches.
                self.pad
                    .menu
                    .focus
                    .filter(|_| self.pad_focus_mode())
                    .map(|target| target.rect)
                    .or_else(|| {
                        let origin = self.pad.menu.origin?;
                        self.key_targets()
                            .iter()
                            .any(|t| t.rect.iter().zip(origin).all(|(a, b)| (a - b).abs() < 0.5))
                            .then_some(origin)
                    })
            })
        }) {
            return true;
        }
        let Some(nav) = nav else {
            return false;
        };
        let targets = self.key_targets();
        if targets.is_empty() {
            return false;
        }
        let find = |rect: Rect| {
            targets
                .iter()
                .find(|t| t.rect.iter().zip(rect).all(|(a, b)| (a - b).abs() < 0.5))
                .copied()
        };
        // The focus: the keyboard's or the controller's, else what a click
        // focused (a slider a click focused changes with the arrows).
        let mut slider_edit = self.pad.menu.slider_edit;
        let mut focus = self
            .pad
            .menu
            .focus
            .filter(|_| self.pad_focus_mode())
            .and_then(|f| find(f.rect));
        if focus.is_none()
            && let Some(clicked) = self.pad.menu.origin.and_then(find)
        {
            focus = Some(clicked);
            slider_edit = true;
        }
        let editor = self.active_editor_overlay();
        let editor_editing = match editor {
            Some(super::EditorOverlay::Sign) => true,
            Some(super::EditorOverlay::Book) => {
                matches!(self.book, Some(super::BookScreen::Edit { .. }))
            }
            None => false,
        };
        let ctx = key_focus::Context {
            slider_edit,
            typing: self.edit_box_focused()
                || (editor_editing && focus.is_none_or(|f| f.kind == Kind::Field)),
            rows_take_enter: self.title.as_ref().is_some_and(|t| t.list_focused()),
            gui: self.gui_size(),
            editor: editor.is_some(),
            editor_editing,
        };
        let act = key_focus::act(nav, focus, &targets, ctx);
        if act == Act::Pass {
            return false;
        }
        // Vanilla moves keyboard focus without changing the hovered slot.
        // `AbstractContainerScreen.getSlotWidgetToMove` prefers the hovered
        // slot for a hotbar swap, then falls back to the focused slot.
        let container_tab = self.title.is_none()
            && (self.screen == Screen::Inventory
                || (self.screen == Screen::Creative && !self.creative_screen.tab().search))
            && key == KeyCode::Tab;
        let hovered = if container_tab
            && self.screen == Screen::Inventory
            && keybinds::key_name(key) == Some(self.settings.keys.get("key.drop"))
        {
            Some(self.cursor.input())
        } else if container_tab && self.settings.keys.container_hotbar_key(key).is_some() {
            self.tab_hotbar_hover()
        } else {
            None
        };
        if !self.pad.menu.keyboard {
            self.pad.menu.key_screen = self.key_screen();
            self.pad.menu.key_restart = None;
        }
        let menu = &mut self.pad.menu;
        menu.keyboard = true;
        menu.origin = None;
        menu.focus = focus;
        menu.slider_edit = slider_edit;
        if menu.pos.is_none() {
            menu.pos = Some(self.cursor.input());
        }
        self.key_focus_sends(|game| match (act, focus) {
            (Act::Focus(i), _) => {
                game.focus_on(event_loop, targets[i], hovered.is_none());
                // A previous focus move or a text field's caret click can put
                // the virtual pointer away from the slot under the mouse.
                if let Some(hovered) = hovered
                    && game.cursor.input() != hovered
                {
                    game.pad_pointer_to(event_loop, hovered);
                }
                game.pad.menu.slider_edit = key_focus::slider_edit_on_focus(nav);
            }
            (Act::Step(button), Some(focus)) => {
                if !game.pad_step_value(event_loop, button, focus) {
                    game.pad_focus_move(event_loop, button, focus, &targets);
                }
            }
            (Act::Press, Some(focus)) => {
                // Ctrl+Enter on a focused recipe opens its alternatives
                // overlay instead of placing it (26.4); Ctrl+Space stays the
                // normal placement.
                let ctrl_enter = matches!(key, KeyCode::Enter | KeyCode::NumpadEnter)
                    && game.recipe_book_ctrl_enter(focus);
                if !ctrl_enter {
                    let focus = game.pad_reveal(focus);
                    game.pad.menu.focus = Some(focus);
                    // AbstractButton.keyPressed: onPress, with its click sound.
                    game.pad_click_at(event_loop, focus.center(), false);
                }
            }
            (Act::ClearFocus, _) => game.pad.menu.clear_keyboard_focus(),
            (Act::ToggleSlider, _) => game.pad.menu.slider_edit = !slider_edit,
            (Act::Nudge(sign), Some(focus)) => game.pad_nudge(event_loop, focus, sign),
            _ => {}
        });
        // The narration reads a focused slider's `canChangeValue` from the
        // input type (Tab: it can, an arrow: it can't); keep them in step
        // after Enter flipped it or a click let it.
        if let Some(Target {
            kind: Kind::Slider { .. },
            ..
        }) = self.pad.menu.focus
        {
            self.narration.set_input(if self.pad.menu.slider_edit {
                InputType::KeyboardTab
            } else {
                InputType::KeyboardArrow
            });
        }
        let container =
            self.title.is_none() && matches!(self.screen, Screen::Inventory | Screen::Creative);
        !key_focus::passes_on(act, container)
    }

    fn tab_hotbar_hover(&self) -> Option<(f32, f32)> {
        let batch = self.gui_batch()?;
        // The last keyboard focus can leave a virtual pointer on a slot even
        // though the mouse is outside the inventory.
        let (x, y) = if self.pad.menu.keyboard {
            self.pointer_metrics()?
                .project(self.pad.menu.real_pointer?)
                .input()
        } else {
            self.cursor.input()
        };
        self.slot_at(&batch, x, y).map(|_| (x, y))
    }

    /// Which screen is open, as far as the keyboard's focus cares.
    pub(in crate::game) fn key_screen(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(&self.screen).hash(&mut hasher);
        self.remote_menu_id().hash(&mut hasher);
        if self.screen == Screen::Options {
            std::mem::discriminant(&self.ui.options.page()).hash(&mut hasher);
        }
        self.title
            .as_ref()
            .map(|t| t.screen_key())
            .hash(&mut hasher);
        match self.active_editor_overlay() {
            Some(super::EditorOverlay::Book) => {
                self.book.as_ref().map(super::BookScreen::editor_id)
            }
            Some(super::EditorOverlay::Sign) => self.sign_overlay_id(),
            None => None,
        }
        .hash(&mut hasher);
        self.pad_prompt_key().hash(&mut hasher);
        hasher.finish()
    }

    /// Each poll while the keyboard has the focus: another screen opened
    /// (a pressed button opened it), so once it is drawn the focus starts on
    /// its first widget (`Screen.setInitialFocus` after a key). Whether the
    /// focus is waiting for that or just started again.
    pub(super) fn key_focus_restart(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        targets: &[Target],
    ) -> bool {
        if !self.pad.menu.keyboard {
            return false;
        }
        let screen = self.key_screen();
        if screen != self.pad.menu.key_screen {
            self.pad.menu.key_screen = screen;
            self.pad.menu.key_restart = Some(widgets::generation());
            self.pad.menu.pending = None;
        }
        let Some(changed_at) = self.pad.menu.key_restart else {
            return false;
        };
        // Two frames on: the first may have been drawn before the click.
        if widgets::generation() > changed_at + 1 {
            self.pad.menu.key_restart = None;
            self.pad.menu.focus = None;
            if let Some(first) = self.pad_first_target(targets) {
                self.key_focus_sends(|game| game.pad_focus_on(event_loop, first));
            }
        }
        true
    }

    /// The keyboard's focus moved from `left` to `target`
    /// (`ComponentPath.applyFocus`): a slider's arrows don't change it yet,
    /// a text field takes the typing (a click at its end, where Tab leaves
    /// the caret) and the one left behind lets go of it, and a world or mod row
    /// is selected (`AbstractSelectionList.setFocused`).
    pub(super) fn key_focus_landed(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        left: Option<Target>,
        target: Target,
    ) {
        self.pad.menu.slider_edit = false;
        if left.is_some_and(|l| l.rect == target.rect) {
            return;
        }
        if left.is_some_and(|l| l.kind == Kind::Field)
            && target.kind != Kind::Field
            && let Some(title) = self.title.as_mut()
        {
            title.blur_field();
        }
        if left.is_some_and(|l| l.kind == Kind::Field) && target.kind != Kind::Field {
            self.recipe_search_blur();
        }
        match target.kind {
            Kind::Field => self.key_focus_sends(|game| {
                game.pad_click_at(event_loop, key_focus::field_click(target.rect), false);
            }),
            Kind::Row if !self.pad_focus_selects_mod(target) => {
                let size = self.gui_size();
                if let Some(title) = self.title.as_mut() {
                    title.focus_world_row(target.center(), size);
                }
            }
            _ => {}
        }
    }

    /// The game moved the pointer to `position` itself (`set_pointer`): the mouse is now there,
    /// so the `CursorMoved` that tells of it is no bumped mouse taking the menu from the pad
    /// (`key_focus_mouse`).
    pub(in crate::game) fn pointer_moved_by_game(
        &mut self,
        position: winit::dpi::PhysicalPosition<f64>,
    ) {
        self.pad.menu.real_pointer = Some(position);
    }

    /// The real mouse, before the screen takes it: where it is, and a press
    /// or a scroll hands it the pointer back from the keyboard or the pad, at the
    /// place the mouse left it (`setLastInputType(MOUSE)`).
    ///
    /// Whether the event is the window telling again where the mouse already was (the pointer
    /// came back over the window, the window was mapped again) while the pad or the keyboard's
    /// focus has the pointer. Nothing moved, so the screen doesn't hear of it: the pointer stays
    /// where they put it, and so does their focus.
    pub(in crate::game) fn key_focus_mouse(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        event: &WindowEvent,
    ) -> bool {
        if self.pad.menu.synthetic {
            return false;
        }
        if let WindowEvent::CursorMoved { position, .. } = event
            && self.pad.menu.pos.is_some()
            && self.pad.menu.real_pointer == Some(*position)
        {
            return true;
        }
        // A trigger can send a left click without moving the mouse. In an
        // inventory the visible crosshair is the target, not the hidden OS
        // pointer. Cancel pending actions (including RT), then let the normal
        // mouse handler press there. Actual mouse motion still takes over.
        if self.settings.controller.mixed_input
            && matches!(
                event,
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                }
            )
            && self.pad.in_use
            && self.pad.menu.pos.is_some()
            && !self.pad.menu.keyboard
            && self.title.is_none()
            && matches!(self.screen, Screen::Inventory | Screen::Creative)
            && !self.prompt_open()
            && self.pad.menu.osk.is_none()
            && self.pad_capture().is_none()
        {
            self.pad_cancel_actions(event_loop);
            return false;
        }
        let takeover = match event {
            // Not while the pad holds the radial menu open: as for raw mouse motion in play
            // (`device_event`), a cursor that moved is a bumped mouse.
            WindowEvent::CursorMoved { position, .. } => {
                self.pad.menu.real_pointer != Some(*position) && !self.pad_radial_captures()
            }
            WindowEvent::KeyboardInput { event, .. } => event.state == ElementState::Pressed,
            WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
            WindowEvent::MouseWheel { .. } => true,
            _ => false,
        };
        if takeover {
            // Moved at all, even to the crosshair itself, before the next poll's buttons.
            if matches!(event, WindowEvent::CursorMoved { .. }) {
                self.pad_gives_pointer();
            }
            self.pad_yield_to_desktop(event_loop);
        }
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                if self.pad.menu.real_pointer != Some(*position) {
                    self.pad.menu.mouse_aimed =
                        (self.screen == Screen::Inventory).then(|| self.key_screen());
                }
                self.pad.menu.real_pointer = Some(*position);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } => self.key_focus_to_mouse(event_loop),
            WindowEvent::MouseWheel { .. } => self.key_focus_to_mouse(event_loop),
            _ => {}
        }
        false
    }

    /// Only a press accepted by ScreenEvent.Pre may focus the widget under it.
    pub(in crate::game) fn key_focus_mouse_press(&mut self, event: &WindowEvent) {
        if !self.pad.menu.synthetic
            && self.key_focus_screen()
            && matches!(
                event,
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                }
            )
        {
            let (cx, cy) = self.cursor.input();
            self.pad.menu.origin = self
                .key_targets()
                .into_iter()
                .find(|t| {
                    let [x, y, w, h] = t.rect;
                    cx >= x && cy >= y && cx < x + w && cy < y + h
                })
                .map(|t| t.rect);
        }
    }

    /// The keyboard or the pad lets go of the pointer: it goes back to the real mouse, so a click
    /// lands where the mouse is and not on what the pad had focused.
    fn key_focus_to_mouse(&mut self, event_loop: &dyn EventLoopCtl) {
        if !self.pad.menu.keyboard && self.pad.menu.pos.is_none() {
            return;
        }
        self.pad_gives_pointer();
        let menu = &mut self.pad.menu;
        menu.pending = None;
        menu.nudge = None;
        let real = menu.real_pointer;
        if let (Some(position), Some(id)) = (real, self.virtual_window_id()) {
            let moved = WindowEvent::CursorMoved {
                device_id: DeviceId::dummy(),
                position,
            };
            self.key_focus_sends(|game| game.pad_synthetic_event(event_loop, id, moved));
        }
    }

    /// The pointer events `send` makes are the keyboard focus's, whoever drives the focus when
    /// they're handled: the mods' mouse hooks skip them (`pad_synthetic_event`).
    pub(super) fn key_focus_sends(&mut self, send: impl FnOnce(&mut Self)) {
        let was = std::mem::replace(&mut self.pad.menu.key_sends, true);
        send(self);
        self.pad.menu.key_sends = was;
    }

    /// Each poll: what a click focused is forgotten once it is gone (the
    /// screen changed), and out of menus.
    pub(super) fn key_focus_frame(&mut self) {
        let Some(origin) = self.pad.menu.origin else {
            return;
        };
        let there = self.key_focus_screen()
            && self
                .key_targets()
                .iter()
                .any(|t| t.rect.iter().zip(origin).all(|(a, b)| (a - b).abs() < 0.5));
        if !there {
            self.pad.menu.origin = None;
        }
    }

    /// The keyboard focus the title had while resources loaded
    /// (`StartupMenu`), carried into the game's.
    pub(in crate::game) fn key_focus_adopt(&mut self, focus: Target, slider_edit: bool) {
        let screen = self.key_screen();
        let menu = &mut self.pad.menu;
        menu.key_screen = screen;
        menu.key_restart = None;
        menu.keyboard = true;
        menu.focus = Some(focus);
        menu.slider_edit = slider_edit;
        menu.pos = Some(self.cursor.input());
    }
}
