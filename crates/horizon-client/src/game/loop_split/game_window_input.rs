//! Cursor motion, scroll wheel, mouse button, and keyboard input dispatch.

use super::*;

/// `key.hotbar.1` to `key.hotbar.9` in a menu.
pub(super) const HOTBAR_DIGITS: [KeyCode; 9] = [
    KeyCode::Digit1,
    KeyCode::Digit2,
    KeyCode::Digit3,
    KeyCode::Digit4,
    KeyCode::Digit5,
    KeyCode::Digit6,
    KeyCode::Digit7,
    KeyCode::Digit8,
    KeyCode::Digit9,
];
/// The other keys `InputConstants.Key.getNumericKeyValue` gives a digit.
pub(super) const NUMERIC_KEYS: [KeyCode; 11] = [
    KeyCode::Digit0,
    KeyCode::Numpad0,
    KeyCode::Numpad1,
    KeyCode::Numpad2,
    KeyCode::Numpad3,
    KeyCode::Numpad4,
    KeyCode::Numpad5,
    KeyCode::Numpad6,
    KeyCode::Numpad7,
    KeyCode::Numpad8,
    KeyCode::Numpad9,
];

impl Game<'_> {
    pub(super) fn dispatch_cursor_motion(
        &mut self,
        position: winit::dpi::PhysicalPosition<f64>,
        mouse_post: &mut Option<native_hooks::ScreenMousePost>,
    ) -> Result<()> {
        if let Some(b) = self.pointer_metrics() {
            let previous = self.cursor;
            self.cursor = b.project(position);
            let editor_active = self.active_editor_overlay().is_some();
            match self.screen_mouse_dragged(previous, b) {
                native_hooks::ScreenMousePre::Canceled => return Ok(()),
                native_hooks::ScreenMousePre::Passed(post) => {
                    if self.container_mouse_input_pre(&post) {
                        return Ok(());
                    }
                    self.screen_pointer_motion_drag(&post);
                    *mouse_post = Some(post);
                }
                native_hooks::ScreenMousePre::NotFired => {
                    if self.screen_mouse_moved_canceled(previous, b) {
                        return Ok(());
                    }
                }
            }
            if editor_active {
                return Ok(());
            }
            if self.dialog_open() {
                self.dialog_drag();
            }
            if self.screen == Screen::BlockEditor {
                self.block_editor_drag();
            }
            if self.screen == Screen::Advancements {
                self.advancements_drag();
            }
            if self.screen == Screen::Stats {
                self.stats_drag();
            }
            if self.screen == Screen::DebugOptions {
                self.debug_options_drag();
            }
            if self.screen == Screen::HudEditor {
                self.hud_editor_drag();
            }
            if self.screen == Screen::TouchEditor {
                self.touch_editor_drag();
            }
            if self.screen == Screen::WorldOptions {
                self.world_options_drag();
            }
            if self.screen == Screen::Chat {
                self.chat_drag();
            }
            if self.screen == Screen::Creative {
                let mut batch = HudBatch::scratch(b.gui.size);
                batch.reset_with_gui_size(b.gui);
                let (_, oy) = Self::creative_origin(&batch);
                self.creative_screen
                    .drag_scrollbar(self.cursor.input().1 - oy);
            }
            if self.screen == Screen::Inventory {
                self.station_drag();
                self.recipe_book_drag();
            }
            if matches!(self.screen, Screen::Inventory | Screen::Creative) {
                self.inventory_drag_move();
            }
            if self.title_input_active()
                && let Some(title) = &mut self.title
            {
                title.drag(self.cursor.input(), (b.width, b.height));
                title.drag_field(&self.gui.atlas, self.cursor.input().0);
            }
            if self.dragging && self.screen == Screen::Options {
                self.options_drag()?;
            }
        }
        Ok(())
    }

    pub(super) fn dispatch_wheel_input(
        &mut self,
        delta: MouseScrollDelta,
        mouse_post: &mut Option<native_hooks::ScreenMousePost>,
    ) -> Result<()> {
        let (raw_x, raw_y) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y)),
            MouseScrollDelta::PixelDelta(p) => (p.x / 30.0, p.y / 30.0),
        };
        // MouseHandler.onScroll: discrete scrolling and the wheel sensitivity.
        let discrete = self.settings.discrete_scroll;
        let wheel_sensitivity = f64::from(self.settings.mouse_wheel_sensitivity);
        let scaled = |v: f64| {
            (if discrete {
                horizon_client::mouse::java_signum(v)
            } else {
                v
            }) * wheel_sensitivity
        };
        let d = scaled(raw_y) as f32;
        // ScreenEvent.MouseScrolled.Pre: the open screen hears of
        // the wheel before anything scrolls, and a cancelled turn
        // scrolls nothing — no bundle, no list, slider or
        // scrollbar. The hotbar below reads the wheel only while
        // playing, which the gate excludes. A synthetic wheel
        // targets the screen hooks only on an editor overlay.
        if self.screen_mouse_hooks_input()
            && let Some(screen) = self.screen_view_now()
        {
            let mut canceled = false;
            self.native_screen_mouse_scrolled_pre(
                &screen,
                [scaled(raw_x), scaled(raw_y)],
                glfw_modifiers(self.modifiers),
                &mut canceled,
            );
            if canceled {
                return Ok(());
            }
            *mouse_post = Some(native_hooks::ScreenMousePost::Scroll([
                scaled(raw_x),
                scaled(raw_y),
            ]));
        }
        if let Some(post) = mouse_post.as_ref()
            && self.container_mouse_input_pre(post)
        {
            *mouse_post = None;
            return Ok(());
        }
        // A prompt is vanilla's `Minecraft.screen`, the only one MouseHandler.onScroll
        // tells: the top one hears the wheel, as the click arms below pick it, and
        // nothing behind it does.
        if self.prompt_open() {
            if self.command_prompt.is_some()
                || self.link_prompt.is_some()
                || self.session_joins.asking()
            {
            } else if self.code_of_conduct.is_some() {
                self.code_of_conduct_scroll(d);
            } else if self.server_packs.prompt.is_none() {
                self.dialog_scroll(d);
            }
            return Ok(());
        }
        if self.active_editor_overlay().is_some() {
            return Ok(());
        }
        let stick_scroll = self.pad_stick_scroll();
        let step_scroll = self.pad_step_scroll();
        if self.title_input_active()
            && self.screen != Screen::Win
            && let Some(title) = &mut self.title
        {
            let size = self
                .window
                .as_ref()
                .map(|w| w.inner_size())
                .unwrap_or_default();
            let batch =
                Self::gui_metrics([size.width, size.height], self.settings.gui_scale_inputs());
            let gui = (batch.width, batch.height);
            if step_scroll {
                title.step_scroll(d, self.cursor.input(), gui);
            } else if stick_scroll {
                title.stick_scroll(d, self.cursor.input(), gui);
            } else {
                title.scroll_worlds(d, self.cursor.input(), gui);
            }
        }
        // MouseHandler.onScroll: the hotbar (or the spectator
        // menu) takes the wheel only when no screen is open; a
        // book, lectern, sign or prompt drawn over gameplay is one.
        if self.hotbar_takes_wheel() {
            let scroll = self
                .mouse
                .on_scroll(raw_x, raw_y, discrete, wheel_sensitivity);
            let (horizontal_steps, vertical_steps) = scroll.map_or((0, 0), |(_, steps)| steps);
            if self.hotbar_scroll_canceled(
                [scaled(raw_x), scaled(raw_y)],
                [horizontal_steps, vertical_steps],
            ) {
                return Ok(());
            }
            let Some((wheel, _)) = scroll else {
                return Ok(());
            };
            // MC-266429, off by default: on macOS with Shift held,
            // the wheel arrived horizontal and vanilla's negated
            // value runs the hotbar backwards.
            // The fix recomputes the wheel from the steps, replacing
            // `on_scroll`'s value.
            #[cfg(all(target_os = "macos", feature = "horizon-extras"))]
            let wheel = {
                let _ = wheel;
                macos_shift_hotbar_scroll::adjusted_wheel(
                    horizontal_steps,
                    vertical_steps,
                    self.has_shift_down(),
                    self.settings.extras.macos_shift_hotbar_scroll_fix,
                )
            };
            self.hotbar_wheel_step(wheel, vertical_steps);
        }
        if self.screen == Screen::Chat && d != 0.0 {
            self.chat_scroll(d);
        }
        if self.screen == Screen::Social && d != 0.0 {
            self.social_scroll(d);
        }
        if self.screen == Screen::CommandBlock && d != 0.0 {
            self.command_block_scroll(d);
        }
        if self.screen == Screen::Options && d != 0.0 {
            self.options_scroll(d)?;
        }
        // AbstractContainerScreen.mouseScrolled: a bundle under the
        // cursor takes the wheel before the screen's own scrolling.
        let bundle = bundles::takes_bundle_wheel(self.screen)
            && d != 0.0
            && self.bundle_scroll(scaled(raw_x), scaled(raw_y));
        if self.screen == Screen::Creative && d != 0.0 && !bundle {
            self.creative_screen.wheel(f64::from(d), &self.pack.names);
        }
        if self.screen == Screen::Inventory && d != 0.0 && !bundle {
            self.station_scroll(d);
        }
        if self.screen == Screen::Stats && d != 0.0 {
            self.stats_scroll(d);
        }
        if self.screen == Screen::WorldOptions && d != 0.0 {
            self.world_options_scroll(d);
        }
        if self.screen == Screen::ServerLinks && d != 0.0 {
            self.server_links_scroll(d);
        }
        if self.screen == Screen::DebugOptions && d != 0.0 {
            self.debug_options_scroll(d);
        }
        if self.screen == Screen::HudEditor && d != 0.0 {
            self.hud_editor_scroll(f64::from(d));
        }
        if self.screen == Screen::TouchEditor && d != 0.0 {
            self.touch_editor_scroll(f64::from(d));
        }
        if self.screen == Screen::Advancements {
            self.advancements_scroll(scaled(raw_x) as f32, d);
        }
        Ok(())
    }

    pub(super) fn dispatch_screen_button(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        state: ElementState,
        button: MouseButton,
        origin: input_trace::InputOrigin,
    ) -> Result<()> {
        match (state, button) {
            (state, button) if self.session_joins.asking() => {
                if state == ElementState::Pressed && button == MouseButton::Left {
                    self.session_join_prompt_click();
                }
            }
            (state, button) if self.command_prompt.is_some() => {
                if state == ElementState::Pressed && button == MouseButton::Left {
                    self.command_prompt_click();
                }
            }
            (state, button) if self.link_prompt.is_some() => {
                if state == ElementState::Pressed && button == MouseButton::Left {
                    self.link_prompt_click();
                }
            }
            (state, button) if self.code_of_conduct.is_some() => {
                if state == ElementState::Pressed && button == MouseButton::Left {
                    self.code_of_conduct_click()?;
                }
            }
            (state, button) if self.server_packs.prompt.is_some() => {
                if state == ElementState::Pressed && button == MouseButton::Left {
                    self.pack_prompt_click()?;
                }
            }
            (state, button) if self.dialog_open() => {
                if button == MouseButton::Left {
                    if state == ElementState::Pressed {
                        self.dialog_click()?;
                    } else {
                        self.dialog_release();
                    }
                }
            }
            // ConnectScreen's Cancel, under the prompts and dialogs above.
            (state, button) if self.remote_loading() => {
                if state == ElementState::Pressed && button == MouseButton::Left {
                    self.connect_screen_click()?;
                }
            }
            _ if self.screen == Screen::Win => {}
            (state, button) if self.screen == Screen::Options => {
                if self.options_waiting_for_key() && state == ElementState::Pressed {
                    self.options_bind_mouse(button)?;
                } else if matches!(button, MouseButton::Left | MouseButton::Right) {
                    self.options_mouse(
                        state == ElementState::Pressed,
                        button == MouseButton::Right,
                    )?;
                }
            }
            (ElementState::Released, MouseButton::Left)
                if self.title_input_active() && self.screen != Screen::Options =>
            {
                if let Some(title) = &mut self.title {
                    let slider_released = title.release();
                    title.release_field();
                    if slider_released {
                        self.audio.play_button_click();
                    }
                }
            }
            (state, MouseButton::Left)
                if self.title_input_active() && state == ElementState::Pressed =>
            {
                let size = self
                    .renderer
                    .as_ref()
                    .map(|r| [r.config.width, r.config.height])
                    .unwrap_or([1, 1]);
                let b = Self::gui_metrics(size, self.settings.gui_scale_inputs());
                let atlas = &self.gui.atlas;
                let shift = self.has_shift_down();
                let (action, sound) = self.title.as_mut().map_or((Action::None, false), |t| {
                    let clicked = t.click(
                        self.cursor.input().0,
                        self.cursor.input().1,
                        (b.width, b.height),
                    );
                    t.press_field(atlas, self.cursor.input(), (b.width, b.height), shift);
                    let rules = t.press_rules(atlas, self.cursor.input(), (b.width, b.height));
                    (clicked.0, clicked.1 || rules)
                });
                self.save_title_options();
                if sound {
                    self.audio.play_button_click();
                }
                self.title_action(event_loop, action)?;
                self.reopen_data_packs(event_loop)?;
            }
            // AbstractSelectionList.mouseClicked: the world list takes a
            // click of any button, so the middle one selects its row
            // without joining (only the left click's play icon or its
            // click on the selected row does that).
            (ElementState::Pressed, MouseButton::Middle)
                if self.title_input_active() && self.screen != Screen::Options =>
            {
                let size = self
                    .renderer
                    .as_ref()
                    .map(|r| [r.config.width, r.config.height])
                    .unwrap_or([1, 1]);
                let b = Self::gui_metrics(size, self.settings.gui_scale_inputs());
                if let Some(title) = self.title.as_mut() {
                    title.select_world_at(
                        self.cursor.input().0,
                        self.cursor.input().1,
                        (b.width, b.height),
                    );
                }
            }
            _ if self.title_input_active() => {}
            (state, button) if let Some(editor) = self.active_editor_overlay() => {
                if state == ElementState::Pressed && button == MouseButton::Left {
                    let size = self
                        .renderer
                        .as_ref()
                        .map(|r| [r.config.width, r.config.height])
                        .unwrap_or([1, 1]);
                    match editor {
                        EditorOverlay::Book => self.book_click(size),
                        EditorOverlay::Sign => self.sign_edit_click(size),
                    }
                }
            }
            _ => self.dispatch_game_button(state, button, origin)?,
        }
        Ok(())
    }

    pub(super) fn dispatch_game_button(
        &mut self,
        state: ElementState,
        button: MouseButton,
        origin: input_trace::InputOrigin,
    ) -> Result<()> {
        let pressed = state == ElementState::Pressed;
        // A debug modifier on this button is let go whatever is open, so
        // a screen opened while it was held does not leave it down.
        if !pressed {
            let name = horizon_client::keybinds::mouse_name(button);
            self.debug_keys
                .mouse_button(&self.settings.keys, &name, false);
        }
        if self.replay_takes_click() {
            return Ok(());
        }
        if pressed && self.screen == Screen::Inventory && self.repeat_recipe_trade_mouse(button) {
            return Ok(());
        }
        if matches!(self.screen, Screen::Inventory | Screen::Creative)
            && let Some(key) = self
                .settings
                .keys
                .container_mouse_key(button, self.creative)
        {
            if pressed && self.carried.is_none() {
                self.inventory_hotkey(key);
            }
            // Neither edge of a bound button is an ordinary slot click.
            return Ok(());
        }
        if pressed && self.hud_editor_key_press(&horizon_client::keybinds::mouse_name(button)) {
            return Ok(());
        }
        match self.screen {
            Screen::Playing => {
                if pressed && !self.captured {
                    // `MouseHandler.onButton`: a press with no
                    // screen open grabs the mouse.
                    self.capture_vanilla_grab();
                    return Ok(());
                }
                let input = horizon_client::keybinds::mouse_name(button);
                if self.key_mapping_canceled(Some(input.as_str()), pressed) {
                    self.physical_buttons.remove(&button);
                    return Ok(());
                }
                // MouseHandler.onButton: `KeyMapping.set(mouseKey, pressed)`
                // also holds a debug modifier bound to the button.
                if pressed {
                    self.debug_keys
                        .mouse_button(&self.settings.keys, &input, true);
                }
                self.extras_mouse(button, pressed);
                if pressed
                    && self.settings.keys.get("key.smoothCamera")
                        == horizon_client::keybinds::mouse_name(button)
                {
                    self.smooth_camera_action();
                }
                // `key.fullbright` takes mouse buttons too (`bind_mouse`), and no
                // vanilla mapping translates it: its press is taken here as the key's
                // is. It is not swallowed: the mappings on this button still run below.
                if pressed {
                    self.fullbright_key_press(&input);
                }
                // The Extras shader pack key on a button, likewise: it
                // toggles here, inside the captured path, without taking
                // the button's mappings below.
                if pressed {
                    self.shader_pack_key_press(&input);
                }
                let source = if origin == input_trace::InputOrigin::Agent {
                    Source::Agent
                } else {
                    Source::Keyboard
                };
                for mapped in self.settings.keys.translate_mouse_all(button) {
                    match mapped {
                        Err(b) if !self.shared_default_acts(b, Some(input.as_str())) => {}
                        Err(b) => self.mouse_mapping(b, pressed, source)?,
                        Ok(k) => {
                            self.mapped_key(k, pressed, false, k, source)?;
                        }
                    }
                }
            }
            Screen::Inventory | Screen::Creative
                if !matches!(button, MouseButton::Left | MouseButton::Right) =>
            {
                // AbstractContainerScreen: another button clicks
                // a slot only as the pick block key (its hotbar
                // keys were handled above).
                if self.settings.keys.get("key.pickItem")
                    == horizon_client::keybinds::mouse_name(button)
                {
                    if pressed {
                        self.inventory_pick_press();
                    } else {
                        self.inventory_pick_release();
                    }
                    if let Some(key) = self.container {
                        self.container_changed(key);
                    }
                }
            }
            Screen::Inventory if pressed => {
                self.inventory_press(button == MouseButton::Right);
                if let Some(key) = self.container {
                    self.container_changed(key);
                }
            }
            Screen::Inventory => {
                self.inventory_mouse_release(button == MouseButton::Right);
                self.station_release();
                self.recipe_book_release();
            }
            Screen::Chat if pressed && button == MouseButton::Left => self.chat_click(),
            Screen::Chat if !pressed && button == MouseButton::Left => self.chat_release(),
            Screen::Creative if pressed => {
                self.click_creative(button == MouseButton::Right);
            }
            Screen::Creative => {
                if button == MouseButton::Left {
                    self.creative_screen.release();
                }
                self.inventory_mouse_release(button == MouseButton::Right);
            }
            Screen::Paused if pressed && button == MouseButton::Left && self.pause_menu => {
                self.pause_click()?
            }
            Screen::WorldOptions if pressed && button == MouseButton::Left => {
                self.world_options_click()
            }
            Screen::ServerLinks if pressed && button == MouseButton::Left => {
                self.server_links_click()?
            }
            Screen::DebugOptions if pressed && button == MouseButton::Left => {
                self.debug_options_click()
            }
            Screen::DebugOptions if button == MouseButton::Left => self.debug_options_release(),
            Screen::HudEditor
                if pressed && matches!(button, MouseButton::Left | MouseButton::Right) =>
            {
                self.hud_editor_press(button == MouseButton::Right)
            }
            Screen::HudEditor if button == MouseButton::Left => self.hud_editor_release(),
            Screen::TouchEditor
                if pressed && matches!(button, MouseButton::Left | MouseButton::Right) =>
            {
                self.touch_editor_press(button == MouseButton::Right)
            }
            Screen::TouchEditor if button == MouseButton::Left => self.touch_editor_release(false),
            Screen::ConfirmLink if pressed && button == MouseButton::Left => {
                self.confirm_link_click()
            }
            Screen::DialogWarning if pressed && button == MouseButton::Left => {
                self.dialog_warning_click()?
            }
            Screen::DemoIntro if pressed && button == MouseButton::Left => self.demo_intro_click(),
            Screen::WorldOptions if button == MouseButton::Left => self.world_options_release(),
            Screen::Friends if pressed && button == MouseButton::Left => {
                self.friends_screen_click()
            }
            Screen::Social if pressed && button == MouseButton::Left => self.social_click(),
            Screen::CommandBlock if pressed && button == MouseButton::Left => {
                self.command_block_click()
            }
            Screen::BlockEditor if pressed && button == MouseButton::Left => {
                self.block_editor_click()
            }
            Screen::BlockEditor if button == MouseButton::Left => self.block_editor_release(),
            Screen::Dead if pressed && button == MouseButton::Left => self.death_click()?,
            Screen::Advancements if button == MouseButton::Left => {
                let size = self
                    .renderer
                    .as_ref()
                    .map_or([1, 1], |r| [r.config.width, r.config.height]);
                self.advancements_mouse(pressed, size);
            }
            Screen::Stats if pressed && button == MouseButton::Left => {
                let size = self
                    .renderer
                    .as_ref()
                    .map_or([1, 1], |r| [r.config.width, r.config.height]);
                self.stats_click(size);
            }
            Screen::Stats if button == MouseButton::Left => self.stats_release(),
            Screen::GameModeSwitcher if !pressed => self.switcher_release(button),
            _ => {}
        }
        Ok(())
    }

    /// One key press or release through the screen handling a physical key
    /// takes: the mod screen hooks, menu focus, the overlay trigger, the
    /// release arms, and each screen's own key arm. The touch aux grid's
    /// synthetic keys come through here too, so Tab cycles a dialog's
    /// fields and binding translation stays the single truth.
    pub(in crate::game) fn screen_key_input(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        physical_key: PhysicalKey,
        pressed: bool,
        repeat: bool,
        text: Option<&str>,
        logical_key: &winit::keyboard::Key,
    ) -> Result<()> {
        let key = match physical_key {
            PhysicalKey::Code(key) => Some(key),
            PhysicalKey::Unidentified(_) => None,
        };
        let mut text: Option<String> = text.map(str::to_owned);
        // ScreenEvent.KeyPressed.Pre: the open screen hears of the key before
        // it acts on it, and a cancelled press goes no further: no focus
        // move, no Escape-close, no inventory or hotbar key, no typing by the
        // key itself. It fires after the window's own shortcuts (fullscreen,
        // screenshot, the debug keys, the narrator) so those keep working
        // with a mod that cancels; the key's release still comes through.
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
        if pressed
            && let Some(editor) = self.active_editor_overlay()
            && let Some(key) = key
            && self.screen_key_pressed(key, repeat)
        {
            // CharacterTyped is separate, including for a cancelled key press.
            if self.types_text()
                && let Some(text) = text.as_deref()
            {
                self.screen_text_each(text, |game, c| {
                    if !c.chars().next().is_some_and(char::is_control) {
                        game.editor_input(editor, None, Some(c));
                    }
                });
            }
            return Ok(());
        }
        let mut typed: Option<String> = None;
        if pressed && self.active_editor_overlay().is_none() {
            let title_text = control::title_owns_text(&self.screen, self.title.is_some());
            if self.screen_hooks_open()
                && self.screen != Screen::Options
                && (!title_text || self.title.as_mut().is_some_and(|t| t.has_caret_field()))
            {
                typed = text.take();
            }
            let canceled = match key {
                Some(key) => self.screen_key_pressed(key, repeat),
                None => false,
            };
            if self.screen_hooks_open()
                && (self.screen == Screen::Options || (title_text && self.types_text()))
            {
                // The hook after the key's own, then the text the key path
                // types in place (its own routing keeps it).
                if let Some(current) = text.as_deref() {
                    let left = self.screen_text_typed(current);
                    if left.as_deref() != Some(current) {
                        // The arm below types what the hook left.
                        text = left;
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
                    && let Some(text) = text.as_deref()
                    && self.types_text()
                {
                    let text: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !text.is_empty() {
                        // Err only says no box of the screen takes it.
                        let _ = self.type_chars_into_screen(&text);
                    }
                }
                return Ok(());
            }
        }
        // Screen.keyPressed: Tab, the arrows and Enter move and press the
        // menu's focus, unless the focused widget or the screen keeps them.
        if pressed
            && let Some(key) = key
            && self.key_focus_key(event_loop, key)
        {
            // The keyboard's focus took the key; its characters are a separate
            // callback and still come (`KeyboardHandler.charTyped`).
            self.screen_chars_typed(typed.as_deref());
            return Ok(());
        }
        let result: Result<()> = (|| {
            // A registered overlay screen takes its trigger key let go.
            if !pressed
                && matches!(self.screen, Screen::Overlay(_))
                && self.active_editor_overlay().is_none()
                && let Some(key) = key
                && self.overlay_key_released(key)
            {
                return Ok(());
            }
            if !pressed
                && let Some(key) = key
                && self.screen_key_released(key)
            {
                // Screen cancellation must not leave a held keyboard mapping down.
                self.keys.remove(&key);
                self.mapped_key_event(key, false, false)?;
                return Ok(());
            }
            if !pressed
                && self.screen == Screen::Options
                && let Some(key) = key
            {
                self.ui.options.modifiers = self.modifiers().bits;
                let events = self.ui.options.key_released(&mut self.settings, key);
                self.handle_option_events(events)?;
            }
            self.dispatch_screen_key_fields(
                event_loop,
                physical_key,
                pressed,
                repeat,
                text.as_deref(),
                logical_key,
                &mut typed,
            )
        })();
        // ScreenEvent.CharacterTyped.Pre: GLFW's char callback comes after its
        // key callback, so a key's characters reach the screen the key left
        // open, after the key's own effects (`KeyboardHandler.charTyped`).
        self.screen_chars_typed(typed.as_deref());
        result
    }

    /// Each screen's own key arm, on a key's fields.
    pub(super) fn dispatch_screen_key_fields(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        physical_key: PhysicalKey,
        pressed: bool,
        repeat: bool,
        text: Option<&str>,
        logical_key: &winit::keyboard::Key,
        typed: &mut Option<String>,
    ) -> Result<()> {
        let key = match physical_key {
            PhysicalKey::Code(key) => Some(key),
            PhysicalKey::Unidentified(_) => None,
        };
        // ConfirmScreen.keyPressed: Escape answers no, once its delay is over.
        if self.screen == Screen::Dead && self.ui.death_confirm.is_some() {
            if pressed
                && key == Some(KeyCode::Escape)
                && self
                    .ui
                    .death_confirm
                    .is_some_and(|t| t.elapsed().as_millis() >= 1000)
            {
                self.death_confirm_answer(false)?;
            }
        } else if self.session_joins.asking() {
            // ConfirmScreen.keyPressed: Escape answers no.
            if pressed && let Some(key) = key {
                self.session_join_prompt_key(key);
            }
        } else if self.command_prompt.is_some() {
            if pressed && let Some(key) = key {
                self.command_prompt_key(key);
            }
        } else if self.link_prompt.is_some() {
            if pressed && key == Some(KeyCode::Escape) {
                self.answer_link_prompt(false);
            }
        } else if self.code_of_conduct.is_some() {
            // CodeOfConductScreen.shouldCloseOnEsc is false: no key leaves the screen.
        } else if self.server_packs.prompt.is_some() {
            if pressed && key == Some(KeyCode::Escape) {
                self.answer_pack_prompt(false)?;
            }
        } else if self.dialog_open() {
            let shortcut = self.edit_shortcut_key(logical_key, physical_key, pressed);
            if pressed && let Some(key) = key {
                self.dialog_key(key, shortcut, text)?
            }
        } else if let Some(editor) = self.active_editor_overlay() {
            if pressed {
                let shortcut = self.edit_shortcut_key(logical_key, physical_key, pressed);
                match editor {
                    EditorOverlay::Book => match shortcut {
                        Some(shortcut) => self.book_shortcut(shortcut),
                        None => {
                            let text = text
                                .filter(|_| self.types_text())
                                .and_then(|text| self.editor_text_pre(text));
                            self.book_input(key, text.as_deref());
                        }
                    },
                    EditorOverlay::Sign => match shortcut {
                        Some(shortcut) => self.sign_shortcut(shortcut),
                        None => {
                            let text = text.and_then(|text| self.editor_text_pre(text));
                            self.sign_input(key, text.as_deref());
                        }
                    },
                }
            }
        } else if self.screen == Screen::Chat && self.title.is_none() {
            if let Some(key) = key {
                if pressed {
                    self.keys.insert(key);
                    self.chat_key_fields(key, logical_key, text, pressed);
                } else {
                    self.keys.remove(&key);
                }
            }
        } else if self.screen == Screen::Creative
            && self.creative_screen.tab().search
            && !self.mod_browser_typing()
            && pressed
            && key != Some(KeyCode::Escape)
        {
            if let Some(key) = key
                && self.search_tab_hotbar_key(key)
            {
                // The hovered slot took the key, and its characters
                // go nowhere (`ignoreTextInput`).
                *typed = None;
            } else if let Some(shortcut) =
                self.edit_shortcut_key(logical_key, physical_key, pressed)
            {
                self.creative_search_shortcut(shortcut);
            } else if let Some(key) = key {
                if !self.creative_search_key(key) {
                    self.creative_search_edit(text);
                }
            } else {
                self.creative_search_edit(text);
            }
        } else if self.recipe_search_focused() && pressed && key != Some(KeyCode::Escape) {
            // The recipe book's search box takes every key but Escape.
            if let Some(shortcut) = self.edit_shortcut_key(logical_key, physical_key, pressed) {
                self.recipe_shortcut(shortcut);
            } else {
                self.recipe_key_code(physical_key, text);
            }
        } else if self.mod_browser_typing() && pressed && key != Some(KeyCode::Escape) {
            // A mod's item panel's search box, as the recipe book's.
            self.mod_browser_key_code(key, logical_key, text, pressed);
        } else if self.station_typing() && pressed && key != Some(KeyCode::Escape) {
            // The anvil rename box takes every key but Escape (AnvilScreen.keyPressed).
            if let Some(shortcut) = self.edit_shortcut_key(logical_key, physical_key, pressed) {
                self.station_shortcut(shortcut);
            } else if let Some(key) = key
                && self.station_key(key)
            {
            } else {
                let backspace = key == Some(KeyCode::Backspace);
                self.station_text(text, backspace);
            }
        } else if self.screen == Screen::WorldOptions && key != Some(KeyCode::Escape) {
            if pressed && let Some(key) = key {
                self.world_options_key_code(key, logical_key, text);
            }
        } else if self.screen == Screen::Win {
            if let Some(key) = key {
                self.win_key_code(key, pressed)?;
            }
        } else if self.screen.takes_presses() && pressed {
            if let Some(key) = key {
                self.screen_press_code(key, logical_key, text);
            }
        } else if self.screen == Screen::Options && pressed {
            // Options consumes presses; releases still reach the bound
            // gameplay mapping below, including sneak/sprint toggles.
            if let Some(shortcut) = self.edit_shortcut_key(logical_key, physical_key, pressed)
                && self.options_shortcut(shortcut)
            {
                return Ok(());
            }
            if let Some(key) = key {
                self.options_key(key, text)?;
            }
        } else if self.screen == Screen::Paused
            && pressed
            && self.pause_menu
            && key != Some(KeyCode::Escape)
        {
            if let Some(key) = key {
                self.native_panel_key_event(key, true, repeat);
                self.pause_key(key)?;
            }
        } else if self.screen == Screen::Dead && pressed {
            if let Some(key) = key {
                self.native_panel_key_event(key, true, repeat);
                self.death_key(key)?;
            }
        } else {
            let state = if pressed {
                ElementState::Pressed
            } else {
                ElementState::Released
            };
            let title_press = self.dispatch_window_key(physical_key, state, repeat)?;
            if title_press {
                if let Some(shortcut) = self.edit_shortcut_key(logical_key, physical_key, pressed) {
                    self.title_shortcut(shortcut);
                    return Ok(());
                }
                self.dispatch_title_press(event_loop, physical_key, text)?;
            }
        }
        Ok(())
    }

    /// Title navigation after any edit shortcut, shared with the virtual keyboard.
    pub(super) fn dispatch_title_press(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        physical_key: PhysicalKey,
        text: Option<&str>,
    ) -> Result<()> {
        // `TabNavigationBar.keyPressed` comes before the open
        // tab's own widgets: Ctrl plus a digit or Tab picks a
        // tab instead of reaching them.
        if let PhysicalKey::Code(key) = physical_key {
            let ctrl = self.has_control_down_with_quirk();
            let shift = self.has_shift_down();
            let tab = self
                .title
                .as_mut()
                .and_then(|t| t.tab_bar_key(key, ctrl, shift));
            if let Some(sound) = tab {
                if sound {
                    self.audio.play_button_click();
                }
                return Ok(());
            }
        }
        let (w, h) = self.gui_size();
        match physical_key {
            // `WorldListEntry.keyPressed`: Space joins too, with the button click sound.
            PhysicalKey::Code(code @ (KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space))
                if code != KeyCode::Space
                    || self.title.as_mut().is_some_and(|t| {
                        !t.has_caret_field()
                            && (t.list_focused()
                                || t.focused_button.is_some()
                                || t.player_action_focused())
                    }) =>
            {
                let (action, sound) = self
                    .title
                    .as_mut()
                    .map_or((Action::None, false), |t| t.confirm_key_size((w, h)));
                self.save_title_options();
                if sound {
                    self.audio.play_button_click();
                }
                self.title_action(event_loop, action)?;
            }
            PhysicalKey::Code(
                key @ (KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::Home
                | KeyCode::End),
            ) if self.title.as_mut().is_some_and(|t| t.has_caret_field()) => {
                self.title_caret_key(key);
            }
            PhysicalKey::Code(
                key @ (KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown),
            ) => {
                let shift = self.has_shift_down();
                if let Some(t) = self.title.as_mut() {
                    t.arrow_key(key, (w, h), shift);
                }
            }
            PhysicalKey::Code(key)
                if self
                    .title
                    .as_mut()
                    .is_some_and(|t| t.page_missing_mods(key, (w, h))) => {}
            PhysicalKey::Code(KeyCode::Backspace) => self.title_edit(None, true),
            PhysicalKey::Code(KeyCode::Tab) => {
                let shift = self.has_shift_down();
                if let Some(t) = self.title.as_mut() {
                    t.tab_dir(shift, (w, h));
                }
            }
            PhysicalKey::Code(KeyCode::Escape) => {
                if let Some(t) = self.title.as_mut() {
                    t.escape();
                    self.reopen_data_packs(event_loop)?;
                }
                self.save_title_options();
            }
            PhysicalKey::Code(KeyCode::F5) => {
                if let Some(t) = self.title.as_mut() {
                    t.refresh_servers();
                }
            }
            _ => self.title_edit(text, false),
        }
        Ok(())
    }

    /// Dispatch a window key left by the screen-specific handlers. Return true
    /// when the title needs the full event for text and edit shortcuts. A release
    /// over the title is consumed without reaching the mappings.
    pub(super) fn dispatch_window_key(
        &mut self,
        physical_key: PhysicalKey,
        state: ElementState,
        repeat: bool,
    ) -> Result<bool> {
        let pressed = state == ElementState::Pressed;
        if self.title_input_active() {
            return Ok(pressed);
        }
        let PhysicalKey::Code(key) = physical_key else {
            return Ok(false);
        };
        // The resource reload's `LoadingOverlay` gates clicks, scroll, IME and
        // `Minecraft.handleKeybinds`, but `KeyMapping.set` for movement mappings does not
        // check `gui.overlay() == null`: in multiplayer the player can walk while it fades out.
        if self.reload_overlay_shown() {
            let canceled = self.key_press_canceled(key, pressed, repeat);
            self.reload_overlay_key(key, pressed, repeat, canceled);
            return Ok(false);
        }
        if self.key_press_canceled(key, pressed, repeat) {
            if self.options.agent_session.is_some() {
                self.events.note(self.ticks, serde_json::json!({
                    "event":"input-canceled", "hook":"key_mapping_pre",
                    "key":horizon_client::keybinds::key_name(key), "input_seq":self.input_trace.events(), "frame":self.frames
                }));
            }
            return Ok(false);
        }
        self.native_panel_key_event(key, pressed, repeat);
        // Screen.keyPressed sees the physical key, repeats included.
        if pressed
            && self.screen == Screen::Inventory
            && (self.merchant_key(key) || self.recipe_book_key(key))
        {
            return Ok(false);
        }
        // `Minecraft.handleKeybinds`: key.smoothCamera is clicked on a repeat too.
        if pressed
            && horizon_client::keybinds::key_name(key)
                .is_some_and(|n| self.settings.keys.get("key.smoothCamera") == n)
        {
            self.smooth_camera_action();
        }
        // `key.fullbright` is Horizon's, unbound by default: no vanilla mapping
        // translates it, so its press is taken here. It is not swallowed: a key it
        // shares with a mapping still drives that mapping, as vanilla runs every
        // mapping bound to a key.
        if pressed
            && !repeat
            && let Some(name) = horizon_client::keybinds::key_name(key)
        {
            self.fullbright_key_press(name);
        }
        // ScreenEvent.KeyPressed.Post / KeyReleased.Post: no screen arm
        // took the key, so the open screen's `keyPressed` returned
        // false; a cancel marks it handled and the game's own key
        // handling never sees it.
        if self.screen_key_post(key, pressed, repeat) {
            return Ok(false);
        }
        self.mapped_key_event(key, pressed, repeat)?;
        Ok(false)
    }
}
