//! Key and mouse mappings in play: toggled sneak and sprint, keys after rebinding, keys held
//! across screens, the hotbar's wheel and bumper steps, and mouse buttons while playing.
use super::pad::{PadId, Played};
use super::*;
use horizon_client::input_source::{Factory, InputHost, InputSource};
use horizon_client::{held::HeldKeys, keymapping::ToggleKeys};
use winit::keyboard::ModifiersState;

fn release_export_modifiers(
    modifiers: &mut ModifiersState,
    physical: &HashSet<KeyCode>,
    keys: &HeldKeys,
) {
    horizon_client_input::modifiers::retain_held(modifiers, |key| {
        physical.contains(&key)
            || keys.held_by(&key, Source::Agent)
            || keys.held_by(&key, Source::Touch)
    });
}

pub(super) fn mouse_hold_index(button: MouseButton) -> Option<usize> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Right => Some(1),
        _ => None,
    }
}

fn toggle_slot(key: KeyCode) -> Option<usize> {
    match key {
        KeyCode::ShiftLeft => Some(0),
        KeyCode::ControlLeft => Some(1),
        _ => None,
    }
}

/// The movement mappings whose held state still tracks the keyboard while the resource
/// reload's `LoadingOverlay` covers the frame: `KeyMapping.set` for these does not check
/// `gui.overlay() == null`.
fn is_reload_movement_mapping(key: KeyCode) -> bool {
    matches!(
        key,
        KeyCode::KeyW
            | KeyCode::KeyA
            | KeyCode::KeyS
            | KeyCode::KeyD
            | KeyCode::Space
            | KeyCode::ShiftLeft
            | KeyCode::ControlLeft
    )
}

/// Applies a translated mapping's press or release to the held state while the reload
/// overlay covers the frame, without any click or `handleKeybinds` effect. Returns whether
/// `key` is one of the movement mappings.
fn apply_reload_movement_key(
    key: KeyCode,
    pressed: bool,
    repeat: bool,
    canceled: bool,
    toggle_options: [bool; 2],
    held_elsewhere: bool,
    keys: &mut HeldKeys,
    toggles: &mut ToggleKeys,
) -> bool {
    if canceled || !is_reload_movement_mapping(key) {
        return false;
    }
    apply_mapped_key_state(
        key,
        pressed,
        repeat,
        Source::Keyboard,
        false,
        toggle_options,
        held_elsewhere,
        keys,
        toggles,
    );
    true
}

/// Update held-key and toggle state for a translated gameplay key.
/// Returns `true` when the press should continue to `key_pressed`.
fn apply_mapped_key_state(
    key: KeyCode,
    pressed: bool,
    repeat: bool,
    source: Source,
    screen_open: bool,
    toggle_options: [bool; 2],
    held_elsewhere: bool,
    keys: &mut HeldKeys,
    toggles: &mut ToggleKeys,
) -> bool {
    // Sneak and sprint are ToggleKeyMappings: a press (or a key
    // repeat) flips them when toggling; only releases reach them
    // behind a screen (KeyboardHandler.keyPress).
    if let Some(slot) = toggle_slot(key) {
        let action = match (pressed, repeat) {
            (false, _) => KeyAction::Release,
            (_, false) => KeyAction::Press,
            (_, true) => KeyAction::Repeat,
        };
        // One device letting go doesn't let go for the other still holding it.
        if !pressed && held_elsewhere {
            return false;
        }
        toggles.key(slot, action, screen_open, toggle_options[slot]);
        let toggle_key = [KeyCode::ShiftLeft, KeyCode::ControlLeft][slot];
        if toggles.is_down(slot) {
            keys.insert(toggle_key);
        } else {
            keys.remove(&toggle_key);
        }
        if !pressed {
            return false;
        }
        if keys.raw(&key) {
            keys.press(key, source);
        }
    } else if !pressed {
        keys.release(&key, source);
        return false;
    } else {
        keys.press(key, source);
    }
    true
}

fn release_export_mapping(
    mapping: std::result::Result<KeyCode, MouseButton>,
    keys: &mut HeldKeys,
    toggles: &mut ToggleKeys,
    options: [bool; 4],
    held_elsewhere: [bool; 4],
) -> Option<usize> {
    let slot = match mapping {
        Ok(key) => {
            if !keys.held_by(&key, Source::Keyboard) || !keys.release(&key, Source::Keyboard) {
                return None;
            }
            [KeyCode::ShiftLeft, KeyCode::ControlLeft]
                .iter()
                .position(|&k| k == key)?
        }
        Err(button) => mouse_hold_index(button)? + 2,
    };
    if held_elsewhere[slot] {
        return None;
    }
    toggles.0[slot].set_down(false, options[slot]);
    Some(slot)
}

/// A gameplay tick's stick: the move vector, the one-tick square-movement opt-out, and the keys a
/// stock stick holds (`Keys::stick`).
pub(super) type TickMove = (Option<[f32; 2]>, bool, Option<[bool; 4]>);

fn toggle_held_by_other_source(slot: usize, input_holds: bool, keys: &HeldKeys) -> bool {
    let key = [KeyCode::ShiftLeft, KeyCode::ControlLeft][slot];
    input_holds
        || keys.held_by(&key, Source::Mod)
        || keys.held_by(&key, Source::Agent)
        || keys.held_by(&key, Source::Touch)
}

fn should_sync_toggle(slot: usize, toggles: &ToggleKeys, keys: &HeldKeys) -> bool {
    let key = [KeyCode::ShiftLeft, KeyCode::ControlLeft][slot];
    toggles.is_down(slot)
        || (!keys.held_by(&key, Source::Mod)
            && !keys.held_by(&key, Source::Agent)
            && !keys.held_by(&key, Source::Touch))
}

impl Game<'_> {
    /// Keep the held-key state of toggled sneak and sprint in step with their mapping.
    /// `KeyMapping.resetToggleKeys`: every toggle mapping up, and the latched sneak and sprint
    /// keys with it.
    pub(super) fn reset_toggle_keys(&mut self) {
        self.agent_mouse_holds = [false; 2];
        for key in &mut self.toggles.0 {
            key.reset();
        }
        self.sync_toggle(0);
        self.sync_toggle(1);
        self.left = false;
        self.right = false;
    }
    /// key.smoothCamera from any device toggles the cinematic camera in play.
    pub(super) fn smooth_camera_action(&mut self) {
        if self.screen == Screen::Playing {
            self.smooth_camera = !self.smooth_camera;
        }
    }
    pub(super) fn sync_toggle(&mut self, slot: usize) {
        let key = [KeyCode::ShiftLeft, KeyCode::ControlLeft][slot];
        if self.toggles.is_down(slot) {
            self.keys.insert(key);
        } else {
            self.keys.remove(&key);
        }
    }
    pub(super) fn update_modifiers(&mut self, state: winit::keyboard::ModifiersState) {
        self.modifiers = state;
        if let Some(title) = &mut self.title {
            title.set_alt_down(state.alt_key());
        }
        // Whether another device (the pad, a registered source, a mod, or the agent) still holds
        // sneak or sprint.
        let elsewhere = [
            toggle_held_by_other_source(SNEAK, self.input_holds("key.sneak"), &self.keys),
            toggle_held_by_other_source(SPRINT, self.input_holds("key.sprint"), &self.keys),
        ];
        horizon_client_input::modifiers::reconcile(
            self.modifiers,
            &mut self.physical_keys,
            &self.settings.keys,
            &mut self.toggles,
            [self.settings.toggle_crouch, self.settings.toggle_sprint],
            elsewhere,
        );
        for slot in [SNEAK, SPRINT] {
            if should_sync_toggle(slot, &self.toggles, &self.keys) {
                self.sync_toggle(slot);
            }
        }
    }
    /// Let a held sneak, sprint or modifier key go when the keyboard reports
    /// its modifier up. A release does not always reach the mapping: a screen
    /// reads presses only, and an unfocused window is given no release at all,
    /// so the latch would keep the player sneaking or sprinting until the key
    /// is tapped again. The modifier state is what the keyboard itself
    /// asserts, so it settles the question. A mapping that toggles, or one a
    /// pad latched, keeps its state: `set_down(false, needs_toggle)` leaves
    /// those alone, and a toggle the player asked for is meant to outlive the
    /// key. A mapping rebound away from its modifier is left alone too: the
    /// modifier says nothing about it, and so is one a controller holds.
    ///
    /// Only `physical_keys` is cleared directly here; the logical `self.keys`
    /// entries for sneak and sprint are left to the toggle loop below, because
    /// they stand for the mapping and not the physical Shift or Control.
    /// `Screen.hasShiftDown` and `hasControlDown` read the physical state
    /// (vanilla's `InputConstants.isKeyDown`), so a Shift no one is holding
    /// makes every inventory click a shift-click and every throw a whole-stack
    /// drop. Those do not care what sneak and sprint are bound to. A modifier
    /// says nothing about which side is down, so one being up means both
    /// Shifts, or both Controls, are.
    pub(super) fn heal_hold_latches(&mut self) {
        let (shift, control) = (self.modifiers.shift_key(), self.modifiers.control_key());
        if !shift {
            for key in [KeyCode::ShiftLeft, KeyCode::ShiftRight] {
                self.physical_keys.remove(&key);
            }
        }
        if !control {
            for key in [KeyCode::ControlLeft, KeyCode::ControlRight] {
                self.physical_keys.remove(&key);
            }
        }
        if !self.modifiers.alt_key() {
            for key in [KeyCode::AltLeft, KeyCode::AltRight] {
                self.physical_keys.remove(&key);
            }
        }
        if !self.modifiers.super_key() {
            for key in [KeyCode::SuperLeft, KeyCode::SuperRight] {
                self.physical_keys.remove(&key);
            }
        }
        for (slot, mapping, needs_toggle) in [
            (0, "key.sneak", self.settings.toggle_crouch),
            (1, "key.sprint", self.settings.toggle_sprint),
        ] {
            let held = match horizon_client::keybinds::key_code(self.settings.keys.get(mapping)) {
                Some(KeyCode::ShiftLeft | KeyCode::ShiftRight) => shift,
                Some(KeyCode::ControlLeft | KeyCode::ControlRight) => control,
                _ => continue,
            };
            // A controller's stick click acts as the key without setting the modifier: it is held
            // while the pad holds it (or its release waits for a tick), not when the keyboard says.
            // Nor does the modifier say anything of a mod's (`set_mapping_down`) or agent's
            // (`--sneak`, `--sprint`) hold.
            if !held && !toggle_held_by_other_source(slot, self.input_holds(mapping), &self.keys) {
                self.toggles.0[slot].set_down(false, needs_toggle);
                self.sync_toggle(slot);
            }
        }
    }
    /// Whether the other device still holds the sneak or sprint mapping `source` released.
    pub(super) fn toggle_held_elsewhere(&self, slot: usize, key: KeyCode, source: Source) -> bool {
        match source {
            // The built-in pad's toggle-sneak isn't holding it: it has no release that would end
            // it. That setting is the pad's, so a registered source's hold always counts.
            Source::Keyboard => {
                let pad_latch = slot == SNEAK
                    && self.settings.controller.toggle_sneak
                    && self.input_source.is_none();
                !pad_latch && self.input_holds(["key.sneak", "key.sprint"][slot])
            }
            Source::Pad => {
                self.physical_input_holds(Ok(key))
                    || self.touch_holds_action(["key.sneak", "key.sprint"][slot])
            }
            // A touch release is dispatched only once no touch owner
            // holds the action, so what remains is the pad's or the
            // keyboard's hold.
            Source::Touch => {
                self.input_holds(["key.sneak", "key.sprint"][slot])
                    || self.physical_input_holds(Ok(key))
            }
            Source::Agent | Source::Mod => false,
        }
    }
    /// Apply a physical key to every mapping bound to it.
    pub(super) fn mapped_key_event(
        &mut self,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
    ) -> Result<()> {
        // The Extras shader pack key (`shaderPackKey`) is Horizon's own binding, read
        // from the physical key before translation: comparing it with the translated
        // key would fire it for a press of the key its key was rebound from. A held
        // key's repeats do not toggle again. It is not swallowed: a key it shares with
        // a mapping still drives that mapping, as `key.fullbright` does.
        if pressed && !repeat {
            self.pressed_in_play(Played::KeyboardMouse);
            if let Some(name) = horizon_client::keybinds::key_name(key) {
                self.shader_pack_key_press(name);
            }
        }
        // This path translates virtual keys as well. Keep ownership so that
        // a stop, timeout or cancelled task releases every virtual mapping.
        let source = if self.options.agent_session.is_some() {
            Source::Agent
        } else {
            Source::Keyboard
        };
        for mapped in self.settings.keys.translate_all(key) {
            match mapped {
                Ok(k) => {
                    // One physical press can feed several mappings. An open
                    // container handles it once, like Screen.keyPressed.
                    if self.dispatch_mapped_key(k, pressed, repeat, key, source)? {
                        break;
                    }
                }
                Err(button) => {
                    let action = match (pressed, repeat) {
                        (false, _) => KeyAction::Release,
                        (_, false) => KeyAction::Press,
                        (_, true) => KeyAction::Repeat,
                    };
                    if let Some(pressed) = keyboard_button(
                        gameplay_has_keyboard(
                            self.screen,
                            self.title.is_some(),
                            self.screen_over_playing(),
                        ),
                        action,
                    ) {
                        if self.shared_default_acts(button, horizon_client::keybinds::key_name(key))
                        {
                            self.apply_mouse_mapping(button, pressed, source)?;
                        }
                    } else if container_key_clones(button, action) {
                        self.inventory_pick_key();
                    }
                }
            }
        }
        Ok(())
    }
    /// A button went down, not a repeat: while playing, it says what plays (`Pads::played`).
    pub(super) fn pressed_in_play(&mut self, with: Played<PadId>) {
        let playing = gameplay_has_keyboard(
            self.screen,
            self.title.is_some(),
            self.screen_over_playing(),
        );
        if playing {
            self.pad.played = with;
        }
    }
    /// A key event after rebinding, as the default key of its mapping (the
    /// keyboard and controllers both end here). `raw` is the physical key
    /// the event started from (`key` where the caller started from no window
    /// key): the screens act in that keyspace (`Screen.keyPressed`), where
    /// `key`, the vanilla default the mapping translated to, may itself be
    /// another mapping's rebound key. `source` is the device the event came
    /// from: a key stays held while any device holds it.
    pub(super) fn mapped_key(
        &mut self,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        raw: KeyCode,
        source: Source,
    ) -> Result<()> {
        // A physical press that reaches a mapping this way (the window mouse path for a
        // button bound to a key) says what plays, as `mapped_key_event` records for keys.
        // Pad and repeated/agent presses are not the keyboard's.
        if pressed && !repeat && matches!(source, Source::Keyboard) {
            self.pressed_in_play(Played::KeyboardMouse);
        }
        self.dispatch_mapped_key(key, pressed, repeat, raw, source)
            .map(|_| ())
    }

    fn dispatch_mapped_key(
        &mut self,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        raw: KeyCode,
        source: Source,
    ) -> Result<bool> {
        if self.screen == Screen::Playing && self.replay.playing() {
            if !pressed {
                self.keys.release(&key, source);
                return Ok(false);
            }
            // The replay's own keys (`replay_key`); nothing else reaches the recorded player.
            if matches!(key, KeyCode::Escape | KeyCode::KeyP) && !repeat {
                self.key_pressed(key, raw)?;
            }
            return Ok(false);
        }
        let toggle_options = [self.settings.toggle_crouch, self.settings.toggle_sprint];
        let held_elsewhere = !pressed
            && toggle_slot(key).is_some_and(|slot| self.toggle_held_elsewhere(slot, key, source));
        let screen_open = !gameplay_has_keyboard(
            self.screen,
            self.title.is_some(),
            self.screen_over_playing(),
        );
        if !apply_mapped_key_state(
            key,
            pressed,
            repeat,
            source,
            screen_open,
            toggle_options,
            held_elsewhere,
            &mut self.keys,
            &mut self.toggles,
        ) {
            return Ok(false);
        }
        if repeat && !repeat_clicks(key) {
            return Ok(false);
        }
        self.dispatch_key_press(key, raw)
    }
    /// A keyboard event while the resource reload's `LoadingOverlay` covers the frame:
    /// `KeyMapping.set` for movement mappings (WASD, jump, sneak, sprint) does not check
    /// `gui.overlay() == null`, so their held state still updates; clicks, scroll, IME and
    /// `Minecraft.handleKeybinds` stay gated until the overlay is gone. A press a mod
    /// canceled through `key_mapping_pre` changes nothing. Returns whether the key drove a
    /// movement mapping.
    pub(super) fn reload_overlay_key(
        &mut self,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        canceled: bool,
    ) -> bool {
        if !gameplay_has_keyboard(
            self.screen,
            self.title.is_some(),
            self.screen_over_playing(),
        ) {
            return false;
        }
        let toggle_options = [self.settings.toggle_crouch, self.settings.toggle_sprint];
        let mut handled = false;
        for mapped in self.settings.keys.translate_all(key) {
            let Ok(mapped) = mapped else {
                continue;
            };
            let held_elsewhere = !pressed
                && toggle_slot(mapped)
                    .is_some_and(|slot| self.toggle_held_elsewhere(slot, mapped, Source::Keyboard));
            if apply_reload_movement_key(
                mapped,
                pressed,
                repeat,
                canceled,
                toggle_options,
                held_elsewhere,
                &mut self.keys,
                &mut self.toggles,
            ) {
                handled = true;
            }
        }
        handled
    }
    /// `KeyMapping.releaseAll` when a screen opens and
    /// `restoreToggleStatesOnScreenClosed` when it closes.
    pub(super) fn track_toggle_screens(&mut self) {
        let dialog = self.dialog_open();
        drop_held_behind_dialog(dialog, &mut self.keys, &mut self.left, &mut self.right);
        let playing = gameplay_has_keyboard(
            self.screen,
            self.title.is_some(),
            self.screen_over_playing(),
        );
        if playing == self.was_playing {
            return;
        }
        self.was_playing = playing;
        let options = [
            self.settings.toggle_crouch,
            self.settings.toggle_sprint,
            self.settings.toggle_attack,
            self.settings.toggle_use,
        ];
        if playing {
            self.toggles.screen_closed(options);
        } else {
            self.agent_mouse_holds = [false; 2];
            self.toggles.screen_opened(options);
            // releaseAll lets go of keyDebugModifier too: a modifier held on a mouse
            // button whose release a sign, book or dialog then takes is not left down.
            self.debug_keys.modifier_down = false;
        }
        self.sync_toggle(0);
        self.sync_toggle(1);
        self.left = self.toggles.is_down(2);
        self.right = self.toggles.is_down(3);
        if !self.right {
            self.legacy_block_suppressed = None;
        }
    }
    /// `MouseHandler.onScroll`: the hotbar (or the spectator menu) takes the wheel only when no
    /// screen is open; a book, lectern, sign or prompt drawn over gameplay is one.
    pub(super) fn hotbar_takes_wheel(&self) -> bool {
        self.screen == Screen::Playing
            && !self.screen_over_playing()
            && !self.loading_screen_up()
            && self.sleeping.is_none()
            && self.player.is_some()
    }
    /// A mod's `MouseScrolling` cancels the step about to turn the hotbar.
    pub(super) fn hotbar_scroll_canceled(&mut self, scroll: [f64; 2], steps: [i32; 2]) -> bool {
        let mut canceled = false;
        self.native_mouse_scrolling(
            scroll,
            steps,
            [
                self.physical_buttons.contains(&MouseButton::Left),
                self.physical_buttons.contains(&MouseButton::Middle),
                self.physical_buttons.contains(&MouseButton::Right),
            ],
            [self.cursor.input().0, self.cursor.input().1],
            glfw_modifiers(self.modifiers),
            &mut canceled,
        );
        canceled
    }
    /// What one whole wheel step does in play (`MouseHandler.onScroll`): a spectator's menu or
    /// flying speed, else the selected hotbar slot.
    pub(super) fn hotbar_wheel_step(&mut self, wheel: i32, vertical_steps: i32) {
        // A replay's hotbar and spectator menu are the recording's: the wheel and a bumper turn
        // nothing there, though a mod still heard them (`mouse_scrolling`).
        if self.replay.playing() {
            return;
        }
        if self.spectator() && self.spectator_gui.is_menu_active() {
            self.spectator_scroll(-wheel);
        } else if self.spectator() {
            if let Some(player) = &mut self.player {
                player.flying_speed = horizon_client::mouse::spectator_flying_speed(
                    player.flying_speed,
                    vertical_steps,
                );
            }
        } else {
            let next = horizon_client::mouse::ScrollWheelHandler::next_selection(
                f64::from(wheel),
                self.selected as i32,
                9,
            ) as usize;
            if next != self.selected {
                self.selected = next;
                self.legacy_block_suppressed = None;
            }
        }
    }
    /// A step of the hotbar from a controller's bumper: one wheel notch, down for the next slot,
    /// through everything the wheel goes through.
    pub(super) fn hotbar_step(&mut self, next: bool) {
        let wheel = if next { -1 } else { 1 };
        if self.hotbar_takes_wheel()
            && !self.hotbar_scroll_canceled([0.0, f64::from(wheel)], [0, wheel])
        {
            self.hotbar_wheel_step(wheel, wheel);
        }
    }
    /// A mouse mapping pressed or let go by `source`. A release waits while another device holds
    /// the mapping, so letting go of one can't end what the other still presses, as for keys
    /// (`HeldKeys`).
    pub(super) fn mouse_mapping(
        &mut self,
        button: MouseButton,
        pressed: bool,
        source: Source,
    ) -> Result<()> {
        if pressed && matches!(source, Source::Keyboard | Source::Agent) {
            self.pressed_in_play(Played::KeyboardMouse);
        }
        // A single pull can arrive as both a trigger and a mouse button.
        // Overlapping holds share the first press as well as the last release.
        if pressed
            && self.settings.controller.mixed_input
            && matches!(source, Source::Keyboard | Source::Pad)
            && match button {
                // In toggle mode the first press may have just turned the action off.
                MouseButton::Left => self.left || self.settings.toggle_attack,
                MouseButton::Right => self.right || self.settings.toggle_use,
                _ => false,
            }
            && self.mouse_mapping_held_elsewhere(button, source)
        {
            return Ok(());
        }
        self.apply_mouse_mapping(button, pressed, source)
    }
    /// `mouse_mapping`, for a key bound to it too: that one repeats while held.
    fn apply_mouse_mapping(
        &mut self,
        button: MouseButton,
        pressed: bool,
        source: Source,
    ) -> Result<()> {
        if let Some(slot) = mouse_hold_index(button) {
            if ![self.left, self.right][slot] {
                self.agent_mouse_holds[slot] = false;
            }
            if source == Source::Agent {
                self.agent_mouse_holds[slot] = pressed && self.sleeping.is_none();
            }
        }
        if !pressed && self.mouse_mapping_held_elsewhere(button, source) {
            return Ok(());
        }
        self.play_mouse(button, pressed)
    }
    /// Whether a device other than `source` holds what `button` stands for. Asks each device's own
    /// live state rather than keeping a count: a screen takes a mouse release without telling the
    /// mappings, and a count would then hold the attack for good. A script keeps no such state, so
    /// nothing waits for a script's mouse hold.
    pub(super) fn mouse_mapping_held_elsewhere(&self, button: MouseButton, source: Source) -> bool {
        let mapping = match button {
            MouseButton::Left => "key.attack",
            MouseButton::Right => "key.use",
            _ => return false,
        };
        match source {
            Source::Keyboard | Source::Agent | Source::Mod | Source::Touch => {
                self.input_holds(mapping)
            }
            Source::Pad => {
                self.physical_input_holds(Err(button))
                    || self.touch_holds_action(mapping)
                    || self.touch_holds_mouse(button)
            }
        }
    }

    fn physical_input_holds(&self, mapping: std::result::Result<KeyCode, MouseButton>) -> bool {
        let keys = &self.settings.keys;
        self.physical_buttons
            .iter()
            .any(|held| keys.translate_mouse_all(*held).contains(&mapping))
            || self
                .physical_keys
                .iter()
                .any(|held| keys.translate_all(*held).contains(&mapping))
    }

    /// Apply the releases the window withheld during export without replaying UI input.
    pub(super) fn reconcile_export_releases(
        &mut self,
        released: &HashSet<std::result::Result<KeyCode, MouseButton>>,
    ) {
        let options = [
            self.settings.toggle_crouch,
            self.settings.toggle_sprint,
            self.settings.toggle_attack,
            self.settings.toggle_use,
        ];
        let held_elsewhere = [
            self.input_holds("key.sneak"),
            self.input_holds("key.sprint"),
            self.agent_mouse_holds[0] || self.input_holds("key.attack"),
            self.agent_mouse_holds[1] || self.input_holds("key.use"),
        ];
        release_export_modifiers(&mut self.modifiers, &self.physical_keys, &self.keys);
        self.reconcile_export_mouse_buttons([held_elsewhere[2], held_elsewhere[3]]);
        for &mapping in released {
            if self.physical_input_holds(mapping) {
                continue;
            }
            match release_export_mapping(
                mapping,
                &mut self.keys,
                &mut self.toggles,
                options,
                held_elsewhere,
            ) {
                Some(slot @ (0 | 1)) => self.sync_toggle(slot),
                Some(2) => self.left &= self.toggles.is_down(2),
                Some(3) => {
                    self.right &= self.toggles.is_down(3);
                    if !self.right {
                        self.legacy_block_suppressed = None;
                    }
                }
                _ => {}
            }
        }
    }

    /// Two mappings with one default button are separate mappings all the same
    /// (`Minecraft.handleKeybinds`): whether the middle-button action a physical `input` translated
    /// to is one of those it is bound to, for this player now.
    pub(super) fn shared_default_acts(&self, button: MouseButton, input: Option<&str>) -> bool {
        button != MouseButton::Middle
            || input.is_none_or(|input| self.settings.keys.middle_acts(input, self.spectator()))
    }
    /// A mouse button while playing (window or control socket).
    pub(super) fn play_mouse(&mut self, button: MouseButton, pressed: bool) -> Result<()> {
        if pressed {
            self.extras_click(button);
            self.pvp_click(button);
        }
        if self.sleeping.is_some() {
            return Ok(());
        }
        // key.spectatorHotbar (the middle button) opens the spectator menu
        // and uses its selected item.
        if button == MouseButton::Middle && self.spectator() {
            if pressed {
                self.spectator_action_key();
            }
            return Ok(());
        }
        // MouseHandler.onButton: `KeyMapping.set`, then `KeyMapping.click` for a press.
        self.mouse_mapping_set_down(button, pressed);
        if pressed {
            self.mouse_mapping_click(button);
        }
        Ok(())
    }
}

impl Game<'_> {
    /// Asks the mods about each gameplay mapping a physical input (a key's or a mouse button's
    /// name) is bound to, before the game acts on it: true when one cancels a press. Only while
    /// playing, and nothing is asked with no mod listening.
    pub(super) fn key_mapping_canceled(&mut self, input: Option<&str>, pressed: bool) -> bool {
        let Some(input) = input else {
            return false;
        };
        if !mod_api::__private::listened(mod_api::HookId::KeyMappingPre)
            || !gameplay_has_keyboard(self.screen, self.title.is_some(), self.dialog_open())
        {
            return false;
        }
        let names: Vec<&'static str> = self.settings.keys.translated_mappings(input).collect();
        let mut canceled = false;
        for name in names {
            let mut this = false;
            self.native_key_mapping_pre(name, pressed, &mut this);
            canceled |= this;
        }
        canceled && pressed
    }
    /// `key_mapping_canceled` for a key event, and what a cancel leaves of the key's hold: a first
    /// press that is cancelled never happened, so `restore_held_keys` must not hold it (nor its
    /// repeats); a cancelled repeat only drops its own action and keeps the hold an accepted
    /// press made.
    pub(super) fn key_press_canceled(&mut self, key: KeyCode, pressed: bool, repeat: bool) -> bool {
        if !repeat {
            self.rejected_keys.remove(&key);
        }
        let name = horizon_client::keybinds::key_name(key);
        if !self.key_mapping_canceled(name, pressed) {
            return false;
        }
        if !repeat {
            self.rejected_keys.insert(key);
        }
        if self.rejected_keys.contains(&key) {
            self.physical_keys.remove(&key);
        }
        true
    }
}

/// The input source (docs/layers.md, "Controllers, splitscreen, replays and UI pages"): what
/// gameplay asks of a device beyond the keyboard and mouse, and tells it. Gameplay calls these,
/// never the controller modules. A registered source answers (`input_source`); with none, the
/// internal adapter, the `pad` modules, does until they leave the engine (spec #14205).
impl Game<'_> {
    /// Takes the source out for a call that needs it mutable beside the host (`self`). A panic in
    /// the call isn't caught on this path (the crash handler ends the game), so the source is put
    /// back only on return.
    fn with_input_source<T>(
        &mut self,
        call: impl FnOnce(&mut dyn InputSource, &Self) -> T,
    ) -> Option<T> {
        let mut source = self.input_source.take()?;
        let answer = call(source.as_mut(), self);
        self.input_source = Some(source);
        Some(answer)
    }

    /// Whether a registered source is left unread: a scripted run (`scripted_run`) drives
    /// nothing, the source as the pads, so every question to it answers as an idle device's.
    fn input_source_muted(&self) -> bool {
        self.input_source.is_some() && self.scripted_run()
    }

    /// Once per frame, before the frame's input is read: the source's turn.
    pub(super) fn input_frame(&mut self) {
        if self.input_source_muted() {
            return;
        }
        self.with_input_source(|source, host| source.frame(host));
    }

    /// The analog move vector (`[left, forward]`, -1..1) while a device moves the player.
    pub(super) fn input_move(&self) -> Option<[f32; 2]> {
        match &self.input_source {
            // A scripted run moves the player only as its script says.
            Some(_) if self.input_source_muted() => None,
            Some(source) => source.move_vector(self),
            None => self.pad_move(),
        }
    }

    /// The gameplay tick's stick, its one-tick square-movement opt-out and the keys a stock stick
    /// holds (`Keys::stick`).
    pub(super) fn input_move_for_tick(&self, external_server: bool) -> TickMove {
        self.pad_move_for_tick(external_server)
    }

    /// The gameplay tick doesn't take the stick (`pad_stick_rest`).
    pub(super) fn input_move_rest(&self) {
        self.pad_stick_rest();
    }

    /// Read the actual session, not the last server's reconnect address.
    pub(super) fn input_is_external_multiplayer(&self) -> bool {
        self.remote.as_ref().is_some_and(|r| r.external_server)
    }

    /// Whether a device holds the key mapping named `mapping` (`key.use`).
    pub(super) fn input_holds(&self, mapping: &str) -> bool {
        match &self.input_source {
            // A scripted run holds only what its script does.
            Some(_) if self.input_source_muted() => false,
            Some(source) => source.holds(mapping),
            // Touch buttons hold their labeled actions beside the pad's,
            // including the held toolbar activators a custom button
            // presses, which reach no mapping of their own.
            #[cfg(target_os = "ios")]
            None => {
                self.pad.holds_action(mapping)
                    || self.touch_holds_action(mapping)
                    || self.touch_holds(mapping)
            }
            #[cfg(not(target_os = "ios"))]
            None => self.pad.holds_action(mapping) || self.touch_holds_action(mapping),
        }
    }

    /// Turns the view by what the devices give this frame (`Entity.turn`).
    pub(super) fn input_look(&mut self, seconds: f32) {
        #[cfg(target_os = "ios")]
        self.touch_frame();
        // A scripted run turns the view only as its script says.
        if self.input_source_muted() {
            return;
        }
        let seconds = seconds.min(horizon_client::input_source::LOOK_SECONDS_CAP);
        match self.with_input_source(|source, host| source.look(host, seconds)) {
            Some(Some([yaw, pitch])) => self.look_turn(yaw, pitch),
            Some(None) => {}
            None => self.pad_look(seconds),
        }
    }

    /// The keyboard or mouse acted in play (a key or button pressed): it has control again, though
    /// only moving the mouse takes a pad out of use.
    pub(super) fn input_keyboard_used(&mut self) {
        if self.input_source_muted() {
            return;
        }
        match &mut self.input_source {
            Some(source) => source.keyboard_used(),
            None => self.pad.keyboard_took_over = true,
        }
    }

    /// Whether the pointer event being handled is one a device made (a pad's menu cursor
    /// clicking, a source's, the keyboard's focus clicking a widget), not the mouse's.
    pub(super) fn input_made_pointer_event(&self) -> bool {
        // The keyboard's menu focus marks its clicks with or without a source.
        self.pad.menu.synthetic
            || match &self.input_source {
                Some(_) if self.input_source_muted() => false,
                Some(source) => source.made_pointer_event(),
                None => false,
            }
    }

    /// A new player entity took over (spawn, respawn, a server joined, a dimension change).
    pub(super) fn input_player_replaced(&mut self) {
        match &mut self.input_source {
            Some(source) => source.player_replaced(),
            None => self.pad_player_replaced(),
        }
    }

    /// Whether the drop about to happen is a device's whole-stack drop (it has no Control key to
    /// hold). Asking answers once.
    pub(super) fn input_takes_stack_drop(&mut self) -> bool {
        if self.input_source_muted() {
            return false;
        }
        match &mut self.input_source {
            Some(source) => source.takes_stack_drop(),
            None => std::mem::take(&mut self.pad.drop_stack),
        }
    }

    /// The HUD starts a frame: what a device drew on the last one is gone.
    pub(super) fn input_hud_begin(&mut self) {
        match &mut self.input_source {
            Some(source) => source.hud_begin(),
            None => self.pad.guide_shown.clear(),
        }
    }

    /// Something happened to the player that a device may let them feel.
    pub(super) fn input_feedback(&mut self, event: horizon_client::input_source::Feedback) {
        match &mut self.input_source {
            Some(source) => source.feedback(event),
            None => self.pad_rumble(event.into()),
        }
    }

    /// Whether `key` is held, a movement key by the analog move vector too: as the keys it holds
    /// (`eight_direction_keys`), whatever moves the player. For readers of the keys that aren't
    /// the movement itself.
    pub(super) fn movement_key_held(&self, key: KeyCode) -> bool {
        if self.keys.raw(&key) {
            return true;
        }
        // The pad's as the last tick moved and sent them; another source's by its own heading.
        let [forward, backward, left, right] = match &self.input_source {
            None => self.pad_movement_keys(),
            Some(_) => self
                .input_move()
                .map_or([false; 4], horizon_client::gamepad::eight_direction_keys),
        };
        match key {
            KeyCode::KeyW => forward,
            KeyCode::KeyS => backward,
            KeyCode::KeyA => left,
            KeyCode::KeyD => right,
            _ => false,
        }
    }
}

/// A new game's input source, from the registered factory ([`input_source_for`]).
pub(super) fn input_source(
    role: super::execution_role::ExecutionRole,
) -> Option<Box<dyn InputSource>> {
    input_source_for(role, horizon_client::input_source::factory)
}

/// A new game's input source: its own, from the registered `factory`, for a player's game; none
/// for a server's (the integrated server's thread, a dedicated server), which has no device. A
/// server's game doesn't read the registry, so it doesn't seal it: a registration after a server
/// started still counts for the players' games.
pub(super) fn input_source_for<'a>(
    role: super::execution_role::ExecutionRole,
    factory: impl FnOnce() -> Option<&'a dyn Factory>,
) -> Option<Box<dyn InputSource>> {
    if !role.is_client() {
        return None;
    }
    factory().map(|factory| factory.build())
}

/// What the engine offers an input source: the game it drives, read-only.
impl InputHost for Game<'_> {
    fn menu_open(&self) -> bool {
        self.pad_in_menu()
    }
    fn focused(&self) -> bool {
        self.focused
    }
    fn has_player(&self) -> bool {
        self.player.is_some()
    }
    fn scoping(&self) -> bool {
        Game::scoping(self)
    }
}

/// `KeyboardHandler.keyPress`: a repeat (`InputConstants.REPEAT`) reaches `Screen.keyPressed`
/// and `KeyMapping.set` + `KeyMapping.click` like a press, so holding a key acts again at the
/// system's repeat rate: key.drop keeps throwing, F5 keeps cycling the camera, F swaps the
/// hands, F1 hides and shows the HUD, E opens and closes the inventory, L the advancements,
/// and a hotbar key over a container slot swaps it again (`checkHotbarKeyPressed`).
/// `key` is the vanilla default of the mapping. Not repeated: `handleGlobalKeyPress`'s
/// fullscreen key, taken on the first press only (`action == 1`), and Horizon's emote key,
/// whose wheel a hold keeps open until the key is let go.
fn repeat_clicks(key: KeyCode) -> bool {
    !matches!(key, KeyCode::F11 | KeyCode::KeyB)
}

#[cfg(test)]
mod tests {
    use super::{
        HashSet, HeldKeys, KeyCode, ModifiersState, MouseButton, Source, ToggleKeys,
        apply_mapped_key_state, apply_reload_movement_key, release_export_mapping,
        release_export_modifiers,
    };
    use horizon_client::actions::Action;

    #[test]
    fn export_releases_clear_physical_movement_and_attack_without_ending_other_holds() {
        let mut keys = HeldKeys::default();
        let mut toggles = ToggleKeys::default();
        let options = [false; 4];
        for key in [KeyCode::KeyW, KeyCode::Space, KeyCode::KeyA] {
            keys.press(key, Source::Keyboard);
        }
        keys.press(KeyCode::Space, Source::Pad);
        keys.press(KeyCode::KeyA, Source::Agent);
        keys.press(KeyCode::ControlLeft, Source::Agent);
        toggles.0[2].set_down(true, false);
        toggles.0[3].set_down(true, false);
        // The window registered the releases in its physical sets while the gameplay
        // keys, modifier word and raw mouse latch stayed as they were.
        let mut modifiers = ModifiersState::SHIFT | ModifiersState::CONTROL | ModifiersState::ALT;
        let mut raw_mouse = [true, true];
        let physical_keys = HashSet::from([KeyCode::AltRight]);
        let physical_buttons = HashSet::new();
        let held_elsewhere = [false, false, false, true];
        release_export_modifiers(&mut modifiers, &physical_keys, &keys);
        crate::game::extras::release_raw_mouse_buttons(
            &mut raw_mouse,
            &physical_buttons,
            [held_elsewhere[2], held_elsewhere[3]],
        );
        assert_eq!(modifiers, ModifiersState::CONTROL | ModifiersState::ALT);
        assert_eq!(raw_mouse, [false, true]);

        assert!(keys.raw(&KeyCode::KeyW) && toggles.is_down(2));
        for mapping in [
            Ok(KeyCode::KeyW),
            Ok(KeyCode::Space),
            Ok(KeyCode::KeyA),
            Err(MouseButton::Left),
            Err(MouseButton::Right),
        ] {
            release_export_mapping(mapping, &mut keys, &mut toggles, options, held_elsewhere);
        }
        assert!(!keys.raw(&KeyCode::KeyW));
        assert!(!keys.held_by(&KeyCode::Space, Source::Keyboard));
        assert!(keys.held_by(&KeyCode::Space, Source::Pad));
        assert!(!keys.held_by(&KeyCode::KeyA, Source::Keyboard));
        assert!(keys.held_by(&KeyCode::KeyA, Source::Agent));
        assert!(!toggles.is_down(2));
        assert!(toggles.is_down(3));
    }

    #[test]
    fn mouse_bound_toggle_sprint_and_sneak_stay_toggled_on_release() {
        let mut binds = horizon_client::keybinds::KeyBinds::default();
        binds.set("key.sprint", "key.mouse.5");
        binds.set("key.sneak", "key.mouse.4");

        let mut keys = HeldKeys::default();
        let mut toggles = ToggleKeys::default();
        let toggle_on = [true, true];

        for (button, expected_key) in [
            (MouseButton::Forward, KeyCode::ControlLeft),
            (MouseButton::Back, KeyCode::ShiftLeft),
        ] {
            let mapped = binds.translate_mouse_all(button);
            assert_eq!(mapped, vec![Ok(expected_key)]);

            // Press toggles on; release keeps it active.
            assert!(apply_mapped_key_state(
                expected_key,
                true,
                false,
                Source::Keyboard,
                false,
                toggle_on,
                false,
                &mut keys,
                &mut toggles,
            ));
            assert!(keys.raw(&expected_key));
            assert!(!apply_mapped_key_state(
                expected_key,
                false,
                false,
                Source::Keyboard,
                false,
                toggle_on,
                false,
                &mut keys,
                &mut toggles,
            ));
            assert!(keys.raw(&expected_key));

            // Second press toggles off; release keeps it off.
            assert!(apply_mapped_key_state(
                expected_key,
                true,
                false,
                Source::Keyboard,
                false,
                toggle_on,
                false,
                &mut keys,
                &mut toggles,
            ));
            assert!(!keys.raw(&expected_key));
            assert!(!apply_mapped_key_state(
                expected_key,
                false,
                false,
                Source::Keyboard,
                false,
                toggle_on,
                false,
                &mut keys,
                &mut toggles,
            ));
            assert!(!keys.raw(&expected_key));

            // Hold mode still releases immediately.
            let hold_mode = [false, false];
            assert!(apply_mapped_key_state(
                expected_key,
                true,
                false,
                Source::Keyboard,
                false,
                hold_mode,
                false,
                &mut keys,
                &mut toggles,
            ));
            assert!(keys.raw(&expected_key));
            assert!(!apply_mapped_key_state(
                expected_key,
                false,
                false,
                Source::Keyboard,
                false,
                hold_mode,
                false,
                &mut keys,
                &mut toggles,
            ));
            assert!(!keys.raw(&expected_key));
        }
    }

    #[test]
    fn agent_sneak_is_preserved_across_latch_healing_and_modifier_sync() {
        let mut keys = HeldKeys::default();
        let toggles = ToggleKeys::default();
        keys.press(KeyCode::ShiftLeft, Source::Agent);
        assert!(super::toggle_held_by_other_source(0, false, &keys));
        assert!(!super::should_sync_toggle(0, &toggles, &keys));
        keys.release(&KeyCode::ShiftLeft, Source::Agent);
        // A custom touch button bound to Shift holds sneak the same way.
        keys.press(KeyCode::ShiftLeft, Source::Touch);
        assert!(super::toggle_held_by_other_source(0, false, &keys));
        assert!(!super::should_sync_toggle(0, &toggles, &keys));
        keys.release(&KeyCode::ShiftLeft, Source::Touch);
        assert!(!super::toggle_held_by_other_source(0, false, &keys));
        assert!(super::should_sync_toggle(0, &toggles, &keys));
    }

    #[test]
    fn reload_overlay_tracks_only_movement_mappings() {
        let mut keys = HeldKeys::default();
        let mut toggles = ToggleKeys::default();
        let toggle_off = [false, false];

        for (key, action) in [
            (KeyCode::KeyW, Action::Forward),
            (KeyCode::KeyA, Action::Left),
            (KeyCode::KeyS, Action::Back),
            (KeyCode::KeyD, Action::Right),
            (KeyCode::Space, Action::Jump),
            (KeyCode::ShiftLeft, Action::Sneak),
            (KeyCode::ControlLeft, Action::Sprint),
        ] {
            assert!(apply_reload_movement_key(
                key,
                true,
                false,
                false,
                toggle_off,
                false,
                &mut keys,
                &mut toggles,
            ));
            assert!(keys.held(action), "{key:?} holds {action:?}");
        }
        assert!(!keys.held(Action::Attack));
        assert!(!keys.held(Action::Use));

        // Keys that only drive handleKeybinds (inventory, drop, chat, hotbar) stay gated.
        for key in [KeyCode::KeyE, KeyCode::KeyQ, KeyCode::KeyT, KeyCode::Digit1] {
            assert!(
                !apply_reload_movement_key(
                    key,
                    true,
                    false,
                    false,
                    toggle_off,
                    false,
                    &mut keys,
                    &mut toggles,
                ),
                "{key:?} is not a movement mapping"
            );
            assert!(!keys.raw(&key), "{key:?} was not held");
        }

        // Releasing a movement key lets it go while the others stay held.
        assert!(apply_reload_movement_key(
            KeyCode::KeyW,
            false,
            false,
            false,
            toggle_off,
            false,
            &mut keys,
            &mut toggles,
        ));
        assert!(!keys.held(Action::Forward));
        assert!(!keys.raw(&KeyCode::KeyW));
        assert!(keys.held(Action::Jump));
    }

    #[test]
    fn reload_overlay_sneak_toggle_follows_the_toggle_setting() {
        let mut keys = HeldKeys::default();
        let mut toggles = ToggleKeys::default();
        let toggle_on = [true, true];
        assert!(apply_reload_movement_key(
            KeyCode::ShiftLeft,
            true,
            false,
            false,
            toggle_on,
            false,
            &mut keys,
            &mut toggles,
        ));
        assert!(keys.held(Action::Sneak), "a press toggles sneak on");
        assert!(apply_reload_movement_key(
            KeyCode::ShiftLeft,
            false,
            false,
            false,
            toggle_on,
            false,
            &mut keys,
            &mut toggles,
        ));
        assert!(
            keys.held(Action::Sneak),
            "the release keeps the toggled sneak on"
        );
        assert!(apply_reload_movement_key(
            KeyCode::ShiftLeft,
            true,
            false,
            false,
            toggle_on,
            false,
            &mut keys,
            &mut toggles,
        ));
        assert!(!keys.held(Action::Sneak), "the next press toggles it off");
    }

    #[test]
    fn reload_overlay_canceled_press_changes_no_movement_state() {
        let mut keys = HeldKeys::default();
        let mut toggles = ToggleKeys::default();
        let toggle_on = [true, true];
        for (key, action) in [
            (KeyCode::KeyW, Action::Forward),
            (KeyCode::KeyA, Action::Left),
            (KeyCode::KeyS, Action::Back),
            (KeyCode::KeyD, Action::Right),
            (KeyCode::Space, Action::Jump),
            (KeyCode::ShiftLeft, Action::Sneak),
            (KeyCode::ControlLeft, Action::Sprint),
        ] {
            assert!(!apply_reload_movement_key(
                key,
                true,
                false,
                true,
                toggle_on,
                false,
                &mut keys,
                &mut toggles,
            ));
            assert!(!keys.raw(&key), "{key:?} was not held");
            assert!(!keys.held(action), "{key:?} held {action:?}");
        }
        assert!(
            !toggles.is_down(0) && !toggles.is_down(1),
            "a canceled sneak or sprint press did not toggle"
        );
    }
}
