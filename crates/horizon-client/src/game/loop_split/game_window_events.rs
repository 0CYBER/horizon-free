//! Window event dispatch, focus/loading/closing handling, and redraw frame loop.

use super::*;

impl Game<'_> {
    /// One window event, in the order vanilla's `KeyboardHandler` and `MouseHandler` see it.
    ///
    /// A controller doesn't come through here in play: `pad_action` goes straight to the mappings
    /// (`mapped_key`, `mouse_mapping`). So a key handled below before `mapped_key_event` (a window
    /// shortcut, a special case) never reaches a controller. If a player could want it on one, give
    /// it a handler both can call and a `gamepad::Route` (screenshot and fullscreen do this). A
    /// screen's own raw keys, text and mods' key hooks stay raw on purpose.
    pub(super) fn handle_window_event_inner(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        event: WindowEvent,
    ) {
        self.dispatch_window_event(event_loop, event, input_trace::InputOrigin::User);
    }

    pub(super) fn dispatch_window_event(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        mut event: WindowEvent,
        origin: input_trace::InputOrigin,
    ) {
        self.observe_window_input(&event);
        if self.window_shortcut_consumed(event_loop, &event)
            || self.loading_consumes_window_event(&event)
        {
            return;
        }
        if self.pending_save.is_some() {
            self.dispatch_closing_save_event(event_loop, event);
            return;
        }
        // ScreenEvent.KeyPressed.Pre: the open screen hears of the key before
        // it acts on it, and a cancelled press goes no further — no focus
        // move, no Escape-close, no inventory or hotbar key, no typing by the
        // key itself. It fires after the window's own
        // shortcuts (fullscreen, screenshot, the debug keys, the narrator) so
        // those keep working with a mod that cancels; the key's release still
        // comes through.
        //
        // A key's characters are a separate callback of GLFW's, and it comes
        // after the key callback (`KeyboardHandler.charTyped`): they are taken
        // off the key here and dispatched once the screen has acted on it, on
        // the screen that is open then (`ScreenEvent.CharacterTyped.Pre`).
        // Options keeps its text on the key: its own key path routes a key's
        // text between its boxes and its key-bind capture, and no key that
        // carries text closes that screen or moves its focus. The title's
        // screens keep theirs while no box has focus: Space presses a button
        // there, and the box that opens must not take its character.
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && event.state == ElementState::Pressed
            && let Some(editor) = self.active_editor_overlay()
            && let PhysicalKey::Code(key) = event.physical_key
            && self.screen_key_pressed(key, event.repeat)
        {
            // CharacterTyped is separate, including for a cancelled key press.
            if self.types_text()
                && let Some(text) = event.text.as_deref()
            {
                self.screen_text_each(text, |game, c| {
                    if !c.chars().next().is_some_and(char::is_control) {
                        game.editor_input(editor, None, Some(c));
                    }
                });
            }
            return;
        }
        let mut typed: Option<String> = None;
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = &mut event
            && key_event.state == ElementState::Pressed
            && self.active_editor_overlay().is_none()
        {
            let title_text = control::title_owns_text(&self.screen, self.title.is_some());
            if self.screen_hooks_open()
                && self.screen != Screen::Options
                && (!title_text || self.title.as_mut().is_some_and(|t| t.has_caret_field()))
            {
                typed = key_event.text.take().map(|text| text.to_string());
            }
            let canceled = match key_event.physical_key {
                PhysicalKey::Code(key) => self.screen_key_pressed(key, key_event.repeat),
                PhysicalKey::Unidentified(_) => false,
            };
            if self.screen_hooks_open()
                && (self.screen == Screen::Options || (title_text && self.types_text()))
            {
                // The hook after the key's own, then the text the key path
                // types in place (its own routing keeps it).
                if let Some(text) = key_event.text.as_deref() {
                    let left = self.screen_text_typed(text);
                    if left.as_deref() != Some(text) {
                        key_event.text = left.map(Into::into);
                    }
                }
            }
            if canceled {
                // charTyped is a separate callback: the characters still
                // reach the text box, without the key's own effects. Options'
                // characters already passed the hook in place.
                if let Some(text) = typed.as_deref() {
                    self.screen_chars_typed(Some(text));
                } else if self.screen == Screen::Options
                    && let Some(text) = key_event.text.as_deref()
                    && self.types_text()
                {
                    let text: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !text.is_empty() {
                        // Err only says no box of the screen takes it.
                        let _ = self.type_chars_into_screen(&text);
                    }
                }
                return;
            }
        }
        // Screen.keyPressed: Tab, the arrows and Enter move and press the
        // menu's focus, unless the focused widget or the screen keeps them.
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = &event
            && key_event.state == ElementState::Pressed
            && let PhysicalKey::Code(key) = key_event.physical_key
            && self.key_focus_key(event_loop, key)
        {
            // The keyboard's focus took the key; its characters are a separate
            // callback and still come (`KeyboardHandler.charTyped`).
            self.screen_chars_typed(typed.as_deref());
            return;
        }
        // The Post a mouse input owes once the screen's arms below have handled
        // it (`ScreenEvent.MouseButtonPressed.Post` and its siblings): set where
        // the Pre lets the input through, fired after the arms ran.
        let mut mouse_post: Option<native_hooks::ScreenMousePost> = None;
        let result: Result<()> = (|| {
            if let WindowEvent::MouseInput { state, button, .. } = &event
                && !self.pad_synthetic_input()
            {
                self.track_drag_button(*button, *state == ElementState::Pressed);
            }
            // A registered overlay screen takes its trigger key let go and clicks on it.
            if matches!(self.screen, Screen::Overlay(_))
                && self.active_editor_overlay().is_none()
                && self.overlay_event(&event)
            {
                return Ok(());
            }
            if let WindowEvent::KeyboardInput { event, .. } = &event
                && event.state == ElementState::Released
                && let PhysicalKey::Code(key) = event.physical_key
                && self.screen_key_released(key)
            {
                // Screen cancellation must not leave a held keyboard mapping down.
                self.keys.remove(&key);
                self.mapped_key_event(key, false, false)?;
                return Ok(());
            }
            if let WindowEvent::KeyboardInput { event, .. } = &event
                && event.state == ElementState::Released
                && self.screen == Screen::Options
                && let PhysicalKey::Code(key) = event.physical_key
            {
                self.ui.options.modifiers = self.modifiers().bits;
                let events = self.ui.options.key_released(&mut self.settings, key);
                self.handle_option_events(events)?;
            }
            // ScreenEvent.MouseButtonPressed.Pre / MouseButtonReleased.Pre:
            // the open screen hears of the press before anything reads it, and
            // a cancelled one goes no further — no hotbar key, no slot, no
            // button, no sort, no drag. First in the event, so none of the
            // arms below (which hold the container hotkey and the sort and
            // header buttons too) see it. Synthetic clicks only reach editor hooks.
            if let WindowEvent::MouseInput { state, button, .. } = &event
                && self.screen_mouse_hooks_input()
                && let Some(screen) = self.screen_view_now()
            {
                let (button, modifiers) = (glfw_button(*button), glfw_modifiers(self.modifiers));
                let mut canceled = false;
                if *state == ElementState::Pressed {
                    self.native_screen_mouse_button_pressed_pre(
                        &screen,
                        button,
                        modifiers,
                        &mut canceled,
                    );
                } else {
                    self.native_screen_mouse_button_released_pre(
                        &screen,
                        button,
                        modifiers,
                        &mut canceled,
                    );
                }
                if canceled {
                    self.note_button_cancel(
                        origin,
                        "screen_mouse_button_pre",
                        button,
                        *state == ElementState::Pressed,
                    );
                    return Ok(());
                }
                mouse_post = Some(native_hooks::ScreenMousePost::Button {
                    button,
                    pressed: *state == ElementState::Pressed,
                });
            }
            if let Some(post) = &mouse_post
                && self.container_mouse_input_pre(post)
            {
                mouse_post = None;
                return Ok(());
            }
            // Buttons drawn by screen_widgets also receive the pad's synthetic left press.
            if let WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } = &event
                && self.press_screen_widget()
            {
                mouse_post = None;
                return Ok(());
            }
            self.key_focus_mouse_press(&event);
            match event {
                WindowEvent::CloseRequested => {
                    if !self.settings.quit_shortcuts
                        && horizon_client::input::is_quit_shortcut_down(
                            self.modifiers,
                            &self.physical_keys,
                        )
                    {
                        return Ok(());
                    }
                    self.agent_cancel("the game window was closed; the game saves and exits");
                    self.begin_closing_save(true)?;
                }
                // Input method composition: the committed text types like a key's text.
                WindowEvent::Ime(winit::event::Ime::Commit(text)) => self.ime_commit(&text),
                WindowEvent::Ime(winit::event::Ime::Preedit(text, cursor)) => {
                    self.ime_preedit(&text, cursor)
                }
                WindowEvent::Ime(winit::event::Ime::Disabled) => {
                    horizon_client::preedit::set_preedit(None)
                }
                WindowEvent::Resized(size) => {
                    if let Some(r) = &mut self.renderer {
                        r.resize(size.width, size.height);
                    }
                    self.observe_fullscreen();
                }

                WindowEvent::Focused(focused) => self.update_window_focus(focused),
                WindowEvent::CursorMoved { position, .. } => {
                    self.dispatch_cursor_motion(position, &mut mouse_post)?
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    self.dispatch_wheel_input(delta, &mut mouse_post)?
                }
                WindowEvent::MouseInput { state, button, .. } => {
                    self.dispatch_screen_button(event_loop, state, button, origin)?
                }
                WindowEvent::KeyboardInput { event, .. } => {
                    self.dispatch_screen_key(event_loop, event, &mut typed)?
                }
                WindowEvent::RedrawRequested => self.redraw_window(event_loop)?,
                _ => {}
            }

            Ok(())
        })();
        if let Some(post) = mouse_post
            && result.is_ok()
        {
            self.screen_mouse_post(post);
        }
        // ScreenEvent.CharacterTyped.Pre: GLFW's char callback comes after its
        // key callback, so a key's characters reach the screen the key left
        // open, after the key's own effects (`KeyboardHandler.charTyped`).
        self.screen_chars_typed(typed.as_deref());
        self.apply_pending_mod_link();
        if let Err(e) = result {
            if self.export.is_some() {
                self.abort_export(Some(e.to_string()));
            }
            self.error = Some(e.into());
            self.exit_on_error(event_loop);
        }
    }

    pub(super) fn observe_window_input(&mut self, event: &WindowEvent) {
        // What is typed, clicked or scrolled in the open chat shows on the next frame. Plain mouse
        // movement waits for the next rebuild: a 1000 Hz mouse would otherwise rebuild every frame.
        if self.screen == Screen::Chat
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. }
                    | WindowEvent::ModifiersChanged(_)
                    | WindowEvent::Ime(_)
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::Touch(_)
            )
        {
            self.hud_throttle.invalidate();
        }
        let pressed = match event {
            WindowEvent::KeyboardInput { event, .. } => {
                event.state == ElementState::Pressed && !event.repeat
            }
            WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
            _ => false,
        };
        if pressed && !self.pad.menu.synthetic {
            self.pad_radial_cancel();
        }
        if let WindowEvent::Focused(false) = event {
            self.modifiers = winit::keyboard::ModifiersState::empty();
            self.physical_keys.clear();
            self.physical_buttons.clear();
            self.raw_physical_buttons.clear();
            self.drag_button = None;
            if let Some(title) = &mut self.title {
                title.release();
            }
        }
        if let WindowEvent::ModifiersChanged(m) = event {
            self.update_modifiers(m.state());
        }
        if let WindowEvent::Focused(false) = event {
            self.update_modifiers(winit::keyboard::ModifiersState::empty());
            self.debug_keys.reset();
        }
        // Pack drops on the resource-pack and Create New World screens.
        if let WindowEvent::DroppedFile(path) = event {
            self.drop_pack_file(path);
            if mod_api::__private::listened(mod_api::HookId::ScreenFilesDropped) {
                self.pending_dropped_files.push(path.clone());
            }
        }
    }

    pub(super) fn window_shortcut_consumed(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        event: &WindowEvent,
    ) -> bool {
        // GLFW never hands a field the keys an input method consumes: while a
        // composition is open, and the Enter or Escape that ends it (winit on
        // Windows still sends that one right after `Ime::Commit`).
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = event
            && key_event.state == ElementState::Pressed
            && self.text_field_focused()
            && horizon_client::preedit::should_suppress_key()
        {
            return true;
        }
        // A character that comes with no key (Windows' Alt codes, `Alt` + digits on the numeric
        // keypad: a `WM_CHAR` after the Alt is released) reaches winit as a key event with no
        // physical key. GLFW's char callback types it in the focused text field (`charTyped`),
        // and every screen's key handler here would drop it for want of a key code.
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = event
            && key_event.state == ElementState::Pressed
            && matches!(key_event.physical_key, PhysicalKey::Unidentified(_))
            && let Some(text) = key_event.text.as_deref()
        {
            let text: String = text.chars().filter(|c| !c.is_control()).collect();
            if let Some(editor) = self.active_editor_overlay() {
                if self.types_text()
                    && !text.is_empty()
                    && let Some(text) = self.editor_text_pre(&text)
                {
                    self.editor_input(editor, None, Some(&text));
                }
                return true;
            }
            if !text.is_empty() && self.text_field_focused() && self.types_text() {
                self.screen_text_each(&text, |game, c| {
                    // Err only says no box of the screen takes it.
                    let _ = game.type_chars_into_screen(c);
                });
            }
            return true;
        }
        // Fullscreen is a window shortcut, before screens consume keyboard input.
        // Not Alt or Super on their own: leaving the window isn't playing with the keyboard.
        if let WindowEvent::KeyboardInput { event, .. } = event
            && event.state == ElementState::Pressed
            && !event.repeat
            && !matches!(
                event.physical_key,
                PhysicalKey::Code(
                    KeyCode::AltLeft | KeyCode::AltRight | KeyCode::SuperLeft | KeyCode::SuperRight
                )
            )
        {
            self.pad.keyboard_took_over = true;
        }
        if let WindowEvent::KeyboardInput { event, .. } = event
            && event.state == ElementState::Pressed
            && let PhysicalKey::Code(key) = event.physical_key
            && horizon_client::keybinds::key_name(key)
                == Some(self.settings.keys.get("key.fullscreen"))
            && !(self.screen == Screen::Options && self.options_waiting_for_key())
            // handleGlobalKeyPress returns early while the debug modifier is down: F3+F11 is a
            // debug combination, not the window's fullscreen shortcut.
            && !self.debug_keys.modifier_down
        {
            self.last_input = Instant::now();
            if !event.repeat {
                self.toggle_fullscreen();
            }
            return true;
        }
        // A screenshot is a window shortcut too: vanilla takes it before a
        // screen or a text box consumes the key (`handleGlobalKeyPress`), so
        // it works with chat, a sign or a book open.
        if let WindowEvent::KeyboardInput { event, .. } = event
            && event.state == ElementState::Pressed
            && let PhysicalKey::Code(key) = event.physical_key
        {
            self.last_input = Instant::now();
            if self.screenshot_shortcut(key, event.repeat) {
                return true;
            }
        }
        // KeyboardHandler.keyPress: the debug keys come before the game's.
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = event
            && let PhysicalKey::Code(key) = key_event.physical_key
        {
            use horizon_client::debug_keys::KeyAction;
            let action = match (key_event.state, key_event.repeat) {
                (ElementState::Released, _) => KeyAction::Release,
                (_, false) => KeyAction::Press,
                (_, true) => KeyAction::Repeat,
            };
            if self.debug_key(key, action) {
                return true;
            }
        }
        // KeyboardHandler.keyPress: the narrator hotkey, on every screen and
        // in game, before the screen takes the key.
        if let WindowEvent::KeyboardInput { event, .. } = event {
            self.narrator_hotkey(event);
        }
        if matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::CursorMoved { .. }
        ) {
            self.last_input = Instant::now();
        }
        // Android's touch screen: winit reports it as `Touch`, not as a mouse. A scripted run
        // locks a person's input out (`window_handler::locks_out`), which does not name touch, so
        // a touch there does not lift the AFK cap either.
        if matches!(event, WindowEvent::Touch(_)) && !self.scripted_run() {
            self.last_input = Instant::now();
        }
        if !self.pad_synthetic_input() && window_handler::should_reassert_pointer_capture(event) {
            self.reassert_pointer_capture();
        }
        // The real mouse takes the pointer back from the keyboard's focus. A pointer event that
        // moved nothing isn't the mouse, and goes no further.
        if self.key_focus_mouse(event_loop, event) {
            return true;
        }
        // The screen's narration hears of the input before the screen takes
        // it; the pointer events the keyboard's focus sends aren't the mouse.
        if !self.key_focus_quiet() {
            narrator::narrate_input(&mut self.narration, event, self.cursor.input());
        }
        // MouseHandler.onButton: a mouse-bound global key (fullscreen,
        // screenshot) is taken before the screen, the grab or any mapping
        // sees the press, as the keyboard's are above. Vanilla sets its
        // active button before that dispatch, so a taken press still drags.
        // This sits above the loading and pending-save gates below for the
        // same reason the keyboard globals sit above them: vanilla calls
        // `handleGlobalKeyPress` from `onButton` whatever screen is up, so
        // a mouse-bound global key fires there too. The one exception is an
        // overlay: `onButton` only calls it when `overlay() == null`, so
        // while the pack reload's `LoadingOverlay` is up a mouse-bound
        // global key waits (the keyboard's still fire — `KeyboardHandler`
        // has no such guard); the press is still tracked above, as vanilla
        // sets its active button before that check.
        if let WindowEvent::MouseInput { state, button, .. } = event
            && !self.pad_synthetic_input()
        {
            let pressed = *state == ElementState::Pressed;
            if pressed {
                self.track_drag_button(*button, true);
                if !self.reload_overlay_shown() && self.global_mouse_press(*button) {
                    return true;
                }
            } else {
                // Any release ends the drag, as vanilla clears its active
                // button in `onButton` before the overlay guard — including
                // a release a gate below drops before its own tracking runs.
                self.track_drag_button(*button, false);
            }
            // `MouseHandler.onButton`'s `KeyMapping.set(mouseKey, pressed)`:
            // a mouse-bound debug modifier is down while its button is held,
            // on both edges and whatever gate below drops the press next
            // (the keyboard's debug keys above already track theirs there),
            // so `global_mouse_press` never reads a stale `modifier_down`
            // for a press made while a gate was up. A taken global press
            // returned above without registering, as before.
            self.debug_keys.mouse_button(
                &self.settings.keys,
                &horizon_client::keybinds::mouse_name(*button),
                pressed,
            );
        }
        false
    }

    pub(super) fn loading_consumes_window_event(&mut self, event: &WindowEvent) -> bool {
        // FileFixerProgressScreen: Cancel is the only way out (`shouldCloseOnEsc`
        // is false), so it takes the pointer and Escape does nothing.
        if let Some(starting) = &self.integrated_starting
            && starting.handle.upgrade().is_file_fixing()
        {
            let upgrade = starting.handle.upgrade();
            match event {
                WindowEvent::CursorMoved { position, .. } => {
                    if let Some(metrics) = self.pointer_metrics() {
                        self.cursor = metrics.project(*position);
                    }
                }
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                } if !upgrade.is_canceled() => {
                    let (w, h) = self.gui_size();
                    let (x, y) = horizon_client::level_loading::file_fixer_cancel(w, h);
                    if horizon_client::ui::hovered(self.cursor.input(), x, y, 200.0, 20.0) {
                        self.audio.play_button_click();
                        upgrade.set_canceled();
                    }
                }
                _ => {}
            }
            if matches!(event, WindowEvent::KeyboardInput { .. }) {
                return true;
            }
        }
        let entering = self.pending_entry.is_some() && !self.graphics_api_shown();
        if entering
            && matches!(event, WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape))
        {
            self.displace_pending_replay(mod_api::ReplayError::Unavailable);
            self.pending_entry = None;
            self.perf.cancel_world_opening();
            return true;
        }
        if (entering || self.integrated_starting.is_some())
            && !matches!(
                event,
                WindowEvent::CloseRequested
                    | WindowEvent::Resized(_)
                    | WindowEvent::RedrawRequested
            )
        {
            return true;
        }
        // The pack reload's progress overlay takes no input
        // (`LoadingOverlay`): `spawn_pack_reload` released what was held.
        // A mod that hid it in `reload_overlay` keeps input live instead.
        // Movement mappings still reach `KeyMapping.set` while it is up.
        if self.reload_overlay_shown()
            && !matches!(
                event,
                WindowEvent::CloseRequested
                    | WindowEvent::Focused(_)
                    | WindowEvent::Resized(_)
                    | WindowEvent::RedrawRequested
            )
        {
            if let WindowEvent::KeyboardInput { event, .. } = event {
                let _ = self.dispatch_window_key(event.physical_key, event.state, event.repeat);
            }
            return true;
        }
        false
    }

    pub(super) fn dispatch_closing_save_event(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                if !self.settings.quit_shortcuts
                    && horizon_client::input::is_quit_shortcut_down(
                        self.modifiers,
                        &self.physical_keys,
                    )
                {
                    return;
                }
                self.cancel_export_on_quit();
                self.pending_save.as_mut().unwrap().quit = true;
                self.client_quit.set(ClientQuit::ShuttingDown);
            }
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if !focused {
                    self.capture(false);
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(timing) = &mut self.profile.perf.redraw {
                    timing.skip("closing_save");
                }
                if let Err(error) = self.render_closing_save() {
                    self.error = Some(error.into());
                    self.exit_on_error(event_loop);
                } else {
                    // The keyboard's and now the mouse's global keys sit
                    // above this gate, so a screenshot accepted here is
                    // read back on these frames; complete it as the
                    // normal redraw does, or a quit would drop it before
                    // `save_screenshot` ever starts its write.
                    self.complete_screenshot_result();
                }
            }
            _ => {}
        }
    }

    pub(super) fn update_window_focus(&mut self, focused: bool) {
        self.focused = focused;
        self.focus_lost = (!focused).then(Instant::now);
        if focused {
            self.regrab_on_refocus();
        } else {
            // A held pointer goes with the focus, wherever the
            // system keeps the grab: the window asks for it back
            // when the focus returns (`regrab_on_refocus`).
            let held = self.captured;
            if self.control.is_none() {
                self.keys.clear();
                // Latched sneak/sprint live in `toggles`, not in the
                // physical keys: put them back so a short alt-tab
                // (no pause screen) does not drop them. Only a mapping
                // whose toggle option is on is latched; a held one has
                // no state to keep, and an unfocused window never gets
                // its key release, so leaving it down would keep the
                // player sneaking or sprinting until the key is tapped.
                for (slot, needs_toggle) in [
                    self.settings.toggle_crouch,
                    self.settings.toggle_sprint,
                    self.settings.toggle_attack,
                    self.settings.toggle_use,
                ]
                .into_iter()
                .enumerate()
                {
                    self.toggles.0[slot].set_down(false, needs_toggle);
                }
                self.sync_toggle(0);
                self.sync_toggle(1);
                self.left = false;
                self.right = false;
                self.capture(false);
            }
            self.regrab_on_refocus |= held;
        }
    }

    pub(super) fn redraw_window(&mut self, event_loop: &dyn EventLoopCtl) -> Result<()> {
        if let Some(timing) = &mut self.profile.perf.redraw {
            timing.skip(if self.export.is_some() {
                "export"
            } else {
                "frame_error"
            });
        }
        horizon_client::spans::time("recover_device", || self.recover_device())?;
        self.observe_fullscreen();
        self.sync_ime();
        let now = Instant::now();
        let pointer = self
            .profile
            .perf
            .redraw
            .as_ref()
            .map(|_| (self.os_pointer_visible(), self.captured, self.pad_in_menu()));
        horizon_threads::work::tick_start();
        // The simulation delta: every pass advances `previous`, so ticking,
        // camera and animations see the whole wall time even when a pass
        // draws nothing. The counters below time presented frames instead
        // (`last_presented`, advanced only where a frame was drawn).
        let wall = now.duration_since(self.previous);
        self.previous = now;
        if self.export_held() {
            return Ok(());
        }
        let exporting = self.export.is_some();
        let step = match self.export_begin_frame() {
            Ok(step) => step,
            Err(error) => {
                self.abort_export(Some(error.to_string()));
                return Ok(());
            }
        };
        let elapsed = self
            .export
            .as_ref()
            .map_or(wall, export::Session::frame_elapsed);
        let advance_frame = !exporting || step.is_some();
        if advance_frame {
            self.advance_frame_input(elapsed);
        }
        if self.title.is_none() {
            horizon_client::spans::time("update_world", || self.update_world());
            horizon_client::spans::time("spawn_player", || self.spawn_player())?;
        }
        let updated = Instant::now();
        self.track_toggle_screens();
        self.heal_hold_latches();
        horizon_hooks::engine::published(self.is_published());
        self.report_activity();
        // A queued world request also runs on a frame with no ticks.
        if !exporting {
            let target = self.tick_target_millis();
            let steps = self.clock.advance(elapsed, target);
            self.drain_native_world_request()?;
            self.client_tick_steps(steps, Some(event_loop))?;
        } else {
            let result = (|| {
                if let Some(step) = &step {
                    self.export_tick_frame(step, event_loop)?;
                }
                self.export_progress_frame(event_loop)
            })();
            match result {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(error) => {
                    self.abort_export(Some(error.to_string()));
                    return Ok(());
                }
            }
        }
        if !exporting {
            self.extras_frame(elapsed);
        }
        let completed_live_frame = self.take_live_frame_update();
        if advance_frame || completed_live_frame {
            self.reconnect_when_due()?;
            if let Some(r) = self.renderer.as_mut() {
                r.input_read = Some(Instant::now());
            }
            self.apply_mouse_look();
            self.input_look(elapsed.as_secs_f32());
            self.advance_control_camera_path();
            self.advance_flight();
            self.tick_world_icon();
        }
        let ticked = Instant::now();
        let context = (!exporting).then(|| self.frame_context());
        let framerate_limit = if let Some(context) = context {
            self.framerate_limit_and_cap(context)
        } else {
            options::FrameLimit::UNLIMITED
        };
        self.framerate_limit_answer = Some(framerate_limit);
        let rendered = if exporting {
            self.shader_overlay_frame = false;
            self.export.is_some() && self.export_draw()
        } else if self.skips_render(framerate_limit.value) {
            if let Some(timing) = &mut self.profile.perf.redraw {
                timing.skip("mod_frame_limit");
            }
            self.slowdown.mod_skipped();
            false
        } else {
            let drawn = self.render_and_flip(elapsed)?;
            if !drawn && let Some(timing) = &mut self.profile.perf.redraw {
                timing.skip(match &self.renderer {
                    None => "no_renderer",
                    Some(r) if r.device_lost() => "device_lost",
                    Some(r) => r.not_drawn().map_or("no_draw", |why| why.as_str()),
                });
            }
            drawn
        };
        // Even when the world pass was skipped, finish the player's
        // edits before the next update hands them to the workers.
        if !self.world.immediate_sections.is_empty() {
            self.flush_immediate_meshes(None);
        }
        if !exporting || rendered {
            self.native_frame_end()?;
        }
        // Time since the last presented frame, for the counters timed below:
        // a pass that presented nothing (`rendered == false`) leaves the
        // clock alone, so short swapchain refusals fold into the next shown
        // frame instead of resetting its interval. After a `Suspended` or
        // `Occluded` refusal (minimized or covered window), `on_presented`
        // reports `None` for the first restored frame, so the whole gap is
        // never recorded as one huge frame time; exported frames keep their
        // synthetic step.
        let presented_elapsed = if rendered {
            self.last_presented
                .on_presented(now, exporting.then_some(elapsed))
        } else {
            let refused = self.renderer.as_ref().and_then(|r| r.not_drawn());
            self.last_presented.on_skipped(refused);
            None
        };
        if rendered
            && let Some((visible, grabbed, menu)) = pointer
            && let Some(timing) = &mut self.profile.perf.redraw
        {
            timing.presented(
                now,
                visible,
                grabbed,
                menu,
                !exporting && presented_elapsed.is_some(),
            );
        }
        // The frame's spans, taken every frame they are recorded so they never
        // pile up: the slow-frame line's.
        let frame_spans = if horizon_client::spans::recording_here() {
            horizon_client::spans::take_raw()
        } else {
            Vec::new()
        };
        // The profiler's pie chart (F3+1) collects the frame from the same spans.
        self.debug_charts
            .profiler
            .frame(self.debug, now.elapsed(), &frame_spans);
        let mut perf_times = None;
        let (settled, playing) = frame_autotune::frame_activity(
            context,
            self.screen,
            || self.streaming.terrain_loading(),
            self.screen_over_playing()
                || self.remote_screen_up()
                || self.integrated_starting.is_some()
                || self.pending_entry.is_some()
                || self.pack_reload.is_some(),
        );
        let refresh = self.renderer.as_ref().filter(|_| playing).and_then(|r| {
            frame_autotune::synced_refresh(r.config.present_mode, || self.debug_refresh_rate())
        });
        if let Some(r) = self.renderer.as_mut() {
            let cpu = now.elapsed().saturating_sub(r.last_wait);
            horizon_threads::work::tick_end(cpu.as_nanos() as u64);
            if rendered {
                let ms = |d: Duration| d.as_secs_f32() * 1000.0;
                perf_times = Some((ms(cpu), r.gpu_times.last().copied()));
                if let Some(presented) = presented_elapsed {
                    self.frame_graph.record(
                        ms(presented),
                        ms(cpu),
                        r.gpu_times.last().copied(),
                        ms(r.waited()),
                    );
                }
                if !exporting && let Some(presented) = presented_elapsed {
                    frame_autotune::observe(
                        &self.settings.horizon,
                        settled,
                        (&mut self.gpu_culling_auto, &mut self.dynamic_resolution),
                        &mut self.frame_graph,
                        r,
                        (ms(cpu), ms(presented)),
                    );
                }
                if self.title.is_some() {
                    self.slowdown.leave_world();
                }
                self.slowdown.frame(
                    (
                        &self.settings.horizon,
                        self.settings.render_distance,
                        self.dim.id(),
                        self.settings.vsync,
                    ),
                    r,
                    &self.gpu_culling_auto,
                    framerate_limit,
                    refresh,
                    presented_elapsed
                        .filter(|_| playing)
                        .map(|presented| (ms(cpu), ms(presented))),
                );
                // The frame's CPU, phase and block-entity series align with its
                // frame time below, so they are recorded with it — all skipped
                // together for the first frame after a Suspended/Occluded gap.
                if presented_elapsed.is_some() {
                    self.frame_stats.record_cpu(ms(cpu));
                    let render = r.last_encode;
                    self.frame_stats.record_phases([
                        ms(updated - now),
                        ms(ticked - updated),
                        ms(ticked.elapsed().saturating_sub(r.last_wait + render)),
                        ms(render),
                    ]);
                    self.frame_stats
                        .record_block_entities(r.static_block_entity_frame_stats());
                }
            }
            self.frame_stats.record_gpu(&r.gpu_times);
            if let Some(probe) = &r.latency_probe {
                self.frame_stats.record_input_age(probe.take());
            }
            // An export's interval is the video's step, not the time the frame took.
            self.gpu_utilization
                .frame(&r.gpu_times, presented_elapsed.filter(|_| !exporting));
            r.gpu_times.clear();
        }
        if !exporting {
            self.limit_frame(framerate_limit.value);
        }
        self.hold_next_frame(rendered && !exporting);
        self.update_pause_state();
        self.service_integrated_lod_eviction();
        if let Some(server) = &self.integrated {
            server.set_paused(self.pause);
            server.set_distances(
                self.settings.render_distance,
                self.settings.simulation_distance,
                self.settings.entity_distance,
            );
            self.apply_pvp_legacy_rules();
        }
        self.clock.end_frame(self.pause);
        self.poll_panorama();
        self.complete_screenshot_result();
        if let Some(result) = self.renderer.as_mut().and_then(|r| r.capture_result.take())
            && let Some(reply) = self.pending_render_capture.take()
        {
            let value = result.unwrap_or_else(|e| serde_json::json!({ "error": e }));
            let _ = reply.send(value.to_string());
        }
        if rendered {
            if let Some(presented) = presented_elapsed {
                self.frame_stats.record(presented.as_secs_f32() * 1000.0);
                if let Some((cpu, gpu)) = perf_times {
                    self.record_perf_frame(
                        presented.as_secs_f32() * 1000.0,
                        cpu,
                        gpu,
                        &frame_spans,
                    );
                }
            }
            if horizon_threads::alloc_count::ON {
                self.record_frame_allocs();
            }
            if let Some(presented) = presented_elapsed {
                self.debug_charts
                    .frame_times
                    .log(presented.as_nanos() as i64);
            }
            if self.frames == 0 {
                // The launcher times Play to this line (launcher/src/perf.rs).
                log::info!(
                    "Horizon: first frame after {} ms",
                    self.started.elapsed().as_millis()
                );
            }
            if self.title.is_some() {
                self.perf.title_shown();
            }
            if self.title.is_none()
                && self.screen == Screen::Playing
                && self.player.is_some()
                && !self.shader_overlay_frame
            {
                if let Some(presented) = presented_elapsed {
                    self.perf
                        .frame(presented.as_secs_f32() * 1000.0, &frame_spans);
                }
                if startup::filling() {
                    let mut fill: Vec<(&'static str, usize)> = self.streaming.stages().to_vec();
                    fill.push(("resident", self.world.chunks.len()));
                    fill.push(("uploads", self.pending_uploads.len()));
                    fill.push(("backlog", self.remote_backlog()));
                    startup::counters("world.fill", &fill);
                }
                if startup::on() {
                    startup::view_filled(
                        self.world.chunks.len(),
                        self.streaming.pending()
                            + self.pending_uploads.len()
                            + self.remote_backlog(),
                        self.streaming.radius.max(0) as u32,
                    );
                }
                self.world_frames += 1;
            }
            self.frames += 1;
            self.fps_frames += 1;
            horizon_client::crash::debug_crash_tick();
            if self.fps_at.elapsed() >= Duration::from_secs(1) {
                self.fps = self.fps_frames as f32 / self.fps_at.elapsed().as_secs_f32();
                self.fps_frames = 0;
                self.fps_at = Instant::now();
            }
            if self.options.frames.is_some_and(|f| self.frames >= f)
                || self
                    .options
                    .world_frames
                    .is_some_and(|f| self.world_frames >= f)
            {
                self.client_quit.set(ClientQuit::ShuttingDown);
                event_loop.exit();
            }
        }
        Ok(())
    }

    pub(super) fn advance_frame_input(&mut self, elapsed: Duration) {
        self.frame_ticks = elapsed.as_secs_f32() * 20.0;
        self.upload_pace.frame(elapsed);
        // Arrow-key camera controls belong to gameplay; chat and
        // other screens use the same keys for their own navigation.
        if self.screen == Screen::Playing
            && self.title.is_none()
            && self.sign_edit.is_none()
            && self.book.is_none()
            && !self.dialog_open()
        {
            let turn = |k| f32::from(u8::from(self.keys.raw(&k)));
            let secs = elapsed.as_secs_f32().min(0.1);
            let yaw = (turn(KeyCode::ArrowRight) - turn(KeyCode::ArrowLeft)) * 90.0;
            let pitch = (turn(KeyCode::ArrowDown) - turn(KeyCode::ArrowUp)) * 90.0;
            if yaw != 0.0 || pitch != 0.0 {
                // 90 degrees a second, as `Entity.turn` degrees.
                self.turn_player(f64::from(yaw * secs / 0.15), f64::from(pitch * secs / 0.15));
            }
        }
    }
}
