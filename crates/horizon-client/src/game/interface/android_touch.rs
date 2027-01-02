//! Play touch (Android touch input, part 11a): the landed `TouchControls`
//! state machine wired into play. The joystick and D-pad axes join the
//! `PadState` the pad path already merges; the built-in buttons fire
//! their labeled actions directly, so controller rebindings cannot
//! rename them, and pause is Escape. Camera drags turn through
//! `look_turn`, hotbar taps select a slot, and custom buttons, the player's from `horizon-touch.json` and mods'
//! through the merged feed, drain as key and action tokens.
//!
//! Last device wins: a touch press makes touch the active input and the
//! controls draw; a keyboard, mouse or pad press puts them away until the
//! next touch. Nothing draws before the first touch (the seen latch), so a
//! desktop with no touch surface sees no change.
//!
//! Out of this slice, named gaps: world tap
//! and hold schemes (the crosshair scheme is forced, tap schemes wait),
//! the layout editor (6a/6b/11c), aux keys and touch keyboard (9b), and
//! gyro aim (12).
use super::{Game, Screen};
use horizon_client::actions::Action;
use horizon_client::gamepad::{Button, PadState};
use horizon_client::held::Source;
use horizon_client_ui::touch::{TouchControls, projectile_crosshair};
#[cfg(target_os = "android")]
use horizon_client_ui::touch::{camera_delta, hotbar_slot};
use std::collections::HashMap;
use winit::event::MouseButton;
#[cfg(target_os = "android")]
use winit::event::{Touch, TouchPhase};
use winit::keyboard::KeyCode;

/// The play-touch state: the controls, and whether touch is the device in
/// charge.
#[derive(Default)]
pub(super) struct PlayTouch {
    controls: TouchControls,
    /// A touch has landed at least once: only then may controls draw.
    seen: bool,
    /// Touch was the last device used.
    active: bool,
    /// The built-in buttons dispatched at the last poll, for their edges.
    buttons: PadState,
    /// A touch press can be followed by a release poll before movement ticks.
    jump_pending: bool,
    /// Touch owners per dispatched action: a built-in button and a custom
    /// button can hold the same action, and it releases only when the last
    /// of them lets go.
    actions: HashMap<String, usize>,
    /// Touch owners per dispatched key and mouse button, as `actions`:
    /// every touch press records the same `Source::Touch`, so without
    /// this one finger's release would remove another's hold.
    keys: HashMap<KeyCode, usize>,
    mouse: [usize; 2],
}

/// The labeled action each built-in touch button fires, whatever the
/// controller bindings say: a player who moves controller Jump off South
/// still jumps with the on-screen Jump. Pause has no action; it is Escape.
const TOUCH_BUTTONS: [(Button, Option<&str>); 7] = [
    (Button::South, Some("key.jump")),
    (Button::North, Some("key.inventory")),
    (Button::Start, None),
    (Button::LeftStick, Some("key.sprint")),
    (Button::RightStick, Some("key.sneak")),
    (Button::LeftTrigger, Some("key.use")),
    (Button::RightTrigger, Some("key.attack")),
];

fn touch_button_down(state: &PadState, button: Button) -> bool {
    match button {
        Button::LeftTrigger => state.triggers[0] > 0.0,
        Button::RightTrigger => state.triggers[1] > 0.0,
        _ => state.held(button),
    }
}

impl Game<'_> {
    /// Whether play touch controls draw and act right now.
    pub(super) fn touch_play_active(&self) -> bool {
        self.touch_play.seen && self.touch_play.active
    }

    /// Touch has been used at least once (the seen latch).
    pub(super) fn touch_used(&self) -> bool {
        self.touch_play.seen
    }

    /// A touch landed somewhere (menu or play): touch is in charge.
    #[cfg(target_os = "android")]
    pub(super) fn touch_seen(&mut self) {
        // Reactivating after another device took over honors the yield's
        // deferred clear now, before this finger registers: a finger that
        // ended while touch was inactive had its release dropped, and
        // flipping active back on would cancel the next poll's clear and
        // leave its hold stuck. Clearing here drains that release, and
        // the new finger, not yet registered, is untouched by it.
        if self.touch_play.seen && !self.touch_play.active {
            self.touch_clear();
        }
        self.touch_play.seen = true;
        self.touch_play.active = true;
    }

    /// Another device acted: touch controls go away until the next touch.
    /// Held fingers are released by the next poll's clear, or by the
    /// reactivating touch if one lands first, draining their key releases
    /// either way.
    pub(super) fn touch_yield(&mut self) {
        self.touch_play.active = false;
        // Menu latches die with the takeover so F3 cannot stay held in
        // `physical_keys` or the debug modifier.
        self.release_touch_latches();
        self.touch_cancel_jump();
    }

    pub(super) fn touch_cancel_jump(&mut self) {
        self.touch_play.jump_pending = false;
    }

    /// Consume the press even when Jump is still held or a screen took the tick.
    pub(super) fn jump_for_tick(&mut self, playing: bool) -> bool {
        let tapped = std::mem::take(&mut self.touch_play.jump_pending);
        playing && (tapped || self.keys.held(Action::Jump))
    }

    /// Refresh the controls from the merged settings feed: player buttons
    /// first, then mods', deduplicated by key token, capped, never
    /// persisted. Recomputed on each use so rebinds and newly registered
    /// mod buttons are picked up without a refresh hook of our own.
    fn touch_refresh(&mut self, size: [u32; 2]) {
        let mut settings = self.merged_touch_settings();
        // World tap and hold schemes are a later parity step: force the
        // crosshair scheme so a saved tap layout cannot fire world actions
        // this wiring does not aim.
        settings.crosshair_gestures = false;
        self.touch_play.controls.settings = settings;
        self.touch_play.controls.force_crosshair = true;
        self.touch_play.controls.viewport(size[0], size[1]);
    }

    fn play_touch_surface(&self) -> [u32; 2] {
        self.renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height])
    }

    /// A touch event while playing (menus are parts 9a/11b, `menu_touch`).
    #[cfg(target_os = "android")]
    pub(super) fn play_touch(&mut self, touch: Touch) {
        // A finger that landed before another device took over does not
        // keep steering: its release is the next poll's clear. A fresh
        // press was marked seen by the window handler before this call.
        if !self.touch_play_active() {
            return;
        }
        let size = self.play_touch_surface();
        self.touch_refresh(size);
        let point = [
            (touch.location.x / f64::from(size[0].max(1))) as f32,
            (touch.location.y / f64::from(size[1].max(1))) as f32,
        ];
        if touch.phase == TouchPhase::Started
            && self.hotbar_takes_wheel()
            && !self.spectator()
            && self.touch_play.controls.control_at(point).is_none()
            && self.touch_play.controls.custom_at(point).is_none()
            && let Some(metrics) = self.pointer_metrics()
            && let Some(slot) = hotbar_slot(metrics.width, metrics.height, {
                let at = metrics.project(touch.location).input();
                [at.0, at.1]
            })
        {
            // A hotbar tap selects the slot and owns the finger, so its
            // drag does not also turn the camera.
            self.selected = slot;
            self.touch_play.controls.ignore(touch.id);
            return;
        }
        let (started, ended) = match touch.phase {
            TouchPhase::Started => (true, false),
            TouchPhase::Moved => (false, false),
            TouchPhase::Ended | TouchPhase::Cancelled => (false, true),
        };
        let delta = self
            .touch_play
            .controls
            .update(touch.id, point, started, ended);
        if delta != [0.0; 2] && self.player.is_some() {
            let degrees = camera_delta(delta, size[0], size[1], &self.touch_play.controls.settings);
            // `look_turn` takes Entity.turn units: degrees over 0.15, as
            // the pad look path converts.
            self.look_turn(f64::from(degrees[0]) / 0.15, f64::from(degrees[1]) / 0.15);
        }
    }

    /// Once per poll: this tick's touch `PadState`, or nothing while a menu
    /// is open, another device is in charge, or the window lost focus.
    /// Clearing drains held custom keys so nothing sticks across screens.
    pub(super) fn touch_poll_state(&mut self) -> PadState {
        let playing = self.title.is_none()
            && self.screen == Screen::Playing
            && !self.screen_over_playing()
            && self.player.is_some();
        if !self.touch_play_active()
            || !playing
            || !self.focused
            || self.input_source.is_some()
            || self.scripted_run()
            || self.reload_overlay_shown()
            || self.loading_overlay_preview_blocks_input()
        {
            self.touch_clear();
            return PadState::default();
        }
        let size = self.play_touch_surface();
        self.touch_refresh(size);
        self.touch_sync_flags();
        let state = self.touch_play.controls.poll_state();
        // World taps are out of this slice; never let one queue up.
        let _ = self.touch_play.controls.take_tap();
        self.touch_drain();
        self.touch_dispatch_buttons(&state);
        // Only the axes join the pad merge: the buttons already fired
        // their labeled actions above, so controller rebindings cannot
        // rename them and a held finger is not a held controller button.
        PadState {
            left: state.left,
            right: state.right,
            ..PadState::default()
        }
    }

    /// Whether a touch button, built-in or custom, holds `action` now.
    pub(super) fn touch_holds_action(&self, action: &str) -> bool {
        self.touch_play.actions.contains_key(action)
    }

    /// One touch owner pressing or letting go of `action`: the action
    /// itself fires on the first press and the last release, so a
    /// built-in button and a custom button holding the same action do
    /// not release each other. Held routes (the creative toolbar
    /// activators) do nothing in `pad_action_from`; the count here is
    /// what `input_holds` reads for them.
    fn touch_action(&mut self, action: &str, down: bool) {
        let fire = if down {
            let owners = self
                .touch_play
                .actions
                .entry(action.to_owned())
                .or_default();
            *owners += 1;
            *owners == 1
        } else {
            match self.touch_play.actions.get_mut(action) {
                Some(owners) if *owners > 1 => {
                    *owners -= 1;
                    false
                }
                Some(_) => {
                    self.touch_play.actions.remove(action);
                    true
                }
                // A release with no press on record still reaches the
                // mapping, so nothing can stay held on its account.
                None => true,
            }
        };
        if fire && let Err(e) = self.pad_action_from(action, down, Source::Touch) {
            log::warn!("Horizon: touch action {action}: {e}");
        }
    }

    /// Whether a touch owner holds this mouse button now.
    pub(super) fn touch_holds_mouse(&self, button: MouseButton) -> bool {
        match button {
            MouseButton::Left => self.touch_play.mouse[0] > 0,
            MouseButton::Right => self.touch_play.mouse[1] > 0,
            _ => false,
        }
    }

    /// A mapped key from touch, fired on the first owner's press and
    /// the last owner's release.
    pub(super) fn touch_mapped_key(
        &mut self,
        key: KeyCode,
        down: bool,
    ) -> horizon_client::Result<()> {
        let fire = if down {
            let owners = self.touch_play.keys.entry(key).or_default();
            *owners += 1;
            *owners == 1
        } else {
            match self.touch_play.keys.get_mut(&key) {
                Some(owners) if *owners > 1 => {
                    *owners -= 1;
                    false
                }
                Some(_) => {
                    self.touch_play.keys.remove(&key);
                    true
                }
                None => true,
            }
        };
        if fire {
            self.mapped_key(key, down, false, key, Source::Touch)?;
            if down && Action::Jump.key() == Some(key) && self.keys.held_by(&key, Source::Touch) {
                self.touch_play.jump_pending = true;
            }
        }
        Ok(())
    }

    /// A mouse mapping from touch, as `touch_mapped_key`. `extras`
    /// carries the mod hook and click counters the action route sends;
    /// a custom key token bound to a mouse button never sent them.
    pub(super) fn touch_mouse_mapping(
        &mut self,
        button: MouseButton,
        down: bool,
        extras: bool,
    ) -> horizon_client::Result<()> {
        let slot = match button {
            MouseButton::Left => Some(0),
            MouseButton::Right => Some(1),
            _ => None,
        };
        let fire = match slot {
            Some(slot) if down => {
                self.touch_play.mouse[slot] += 1;
                self.touch_play.mouse[slot] == 1
            }
            Some(slot) if self.touch_play.mouse[slot] > 1 => {
                self.touch_play.mouse[slot] -= 1;
                false
            }
            Some(slot) => {
                self.touch_play.mouse[slot] = 0;
                true
            }
            None => true,
        };
        if !fire {
            return Ok(());
        }
        let playing = self.title.is_none() && self.screen == Screen::Playing;
        if extras
            && playing
            && matches!(button, MouseButton::Left | MouseButton::Right)
            && (down || !self.mouse_mapping_held_elsewhere(button, Source::Touch))
        {
            self.extras_mouse(button, down);
        }
        if !down || playing || !extras {
            self.mouse_mapping(button, down, Source::Touch)?;
        }
        Ok(())
    }

    /// The built-in buttons' edges since the last poll, each firing its
    /// labeled action; Pause is Escape.
    fn touch_dispatch_buttons(&mut self, state: &PadState) {
        let previous = self.touch_play.buttons;
        self.touch_play.buttons = *state;
        for (button, action) in TOUCH_BUTTONS {
            let (was, now) = (
                touch_button_down(&previous, button),
                touch_button_down(state, button),
            );
            if was == now {
                continue;
            }
            match action {
                Some(action) => self.touch_action(action, now),
                None if now => {
                    if let Err(e) = self.pad_back() {
                        log::warn!("Horizon: touch pause: {e}");
                    }
                }
                None => {}
            }
        }
    }

    fn touch_clear(&mut self) {
        // Clear first, then drain exactly once: `clear` queues the held
        // custom keys' releases, and a shortcut that tested the queue
        // before clearing left those releases to be discarded by the
        // next poll, sticking the key.
        self.touch_play.controls.clear();
        self.touch_drain();
        self.touch_dispatch_buttons(&PadState::default());
        self.touch_cancel_jump();
    }

    /// Whether holding a finger on the world uses the held item (food, a
    /// bow, a shield) rather than mining. Food that cannot be eaten now
    /// does not, so the hold still mines.
    fn touch_hold_uses(&self) -> bool {
        let Some(stack) = self.inventory.get(self.selected).and_then(Option::as_ref) else {
            return false;
        };
        let can_eat = self.items().get(&stack.item).is_none_or(|info| {
            horizon_client::item_sync::food(stack, info.food).is_none()
                || self.can_eat(
                    Some(stack),
                    horizon_client::item_sync::can_always_eat(stack, info.can_always_eat),
                )
        });
        can_eat && self.use_duration(stack) > 0
    }

    /// The live facts the controls draw and hit-test by.
    fn touch_sync_flags(&mut self) {
        let stack = self.inventory.get(self.selected).and_then(Option::as_ref);
        let held = stack.map(|s| &*s.item);
        let shield = held == Some("minecraft:shield")
            || self
                .offhand
                .as_ref()
                .is_some_and(|stack| &*stack.item == "minecraft:shield");
        // Read before borrowing the controls: the predicate borrows all of self.
        let hold_uses_item = self.touch_hold_uses();
        let controls = &mut self.touch_play.controls;
        controls.shield_available = shield;
        controls.projectile_crosshair = held.is_some_and(projectile_crosshair);
        controls.sneaking = self.keys.held(Action::Sneak);
        controls.mounted = self.riding.is_some();
        controls.swimming = self
            .player
            .as_ref()
            .is_some_and(|p| p.pose == horizon_client::pose::Pose::Swimming);
        // Flight drives the Up/Down labels and the D-pad sneak centre.
        controls.vertical_movement = self.player.as_ref().is_some_and(|p| p.flying);
        controls.auxiliary_only = false;
        controls.inventory_mode = false;
        controls.hold_uses_item = hold_uses_item;
    }

    /// Custom button tokens and the shortcut request flags, fired through
    /// the same routes a rebound key takes.
    fn touch_drain(&mut self) {
        for (token, down) in self.touch_play.controls.key_events() {
            if let Some(action) = token.strip_prefix("action:") {
                self.touch_action(action, down);
            } else if let Some(key) = horizon_client::keybinds::key_code(&token) {
                for mapped in self.settings.keys.translate_all(key) {
                    let result = match mapped {
                        Ok(k) => self.touch_mapped_key(k, down),
                        Err(button) => self.touch_mouse_mapping(button, down, false),
                    };
                    if let Err(e) = result {
                        log::warn!("Horizon: touch key {token}: {e}");
                    }
                }
            } else {
                log::warn!("Horizon: touch button token {token} names nothing");
            }
        }
        let controls = &mut self.touch_play.controls;
        let clicked = std::mem::take(&mut controls.clicked);
        let chat = std::mem::take(&mut controls.chat_requested);
        let settings = std::mem::take(&mut controls.settings_requested);
        let debug = std::mem::take(&mut controls.debug_requested);
        let perspective = std::mem::take(&mut controls.perspective_requested);
        if clicked {
            self.audio.play_button_click();
        }
        if chat {
            let _ = self.key_pressed(KeyCode::KeyT, KeyCode::KeyT);
        }
        if settings {
            self.open_touch_editor(false);
        }
        if debug {
            // F3 alone has no key_pressed arm; the debug-overlay action
            // is the route that toggles it.
            let _ = self.pad_action("key.debug.overlay", true);
        }
        if perspective {
            let _ = self.key_pressed(KeyCode::F5, KeyCode::F5);
        }
    }

    /// Draw the controls over the HUD, after the pad overlay, only while
    /// playing with touch in charge and the HUD shown.
    #[cfg(target_os = "android")]
    pub(super) fn draw_touch_controls(
        &mut self,
        size: [u32; 2],
        batch: &mut horizon_client::hud::HudBatch,
    ) {
        if !self.touch_play_active()
            || self.ui.hide_gui
            || self.title.is_some()
            || self.screen != Screen::Playing
            || self.screen_over_playing()
            || self.player.is_none()
            || self.reload_overlay_shown()
        {
            return;
        }
        self.touch_refresh(size);
        self.touch_sync_flags();
        self.touch_play.controls.draw(batch, &self.gui.atlas);
    }
}

#[cfg(test)]
mod tests {
    use super::{Button, PadState, TOUCH_BUTTONS, touch_button_down};
    use horizon_client_ui::touch::{Settings, camera_delta, hotbar_slot};

    #[test]
    fn camera_degrees_convert_to_turn_units() {
        // A full-width drag in landscape turns 180 degrees: 1200 turn units.
        let settings = Settings::default();
        let degrees = camera_delta([1.0, 0.0], 2400, 1080, &settings);
        assert!((degrees[0] - 180.0).abs() < 0.001);
        assert!((f64::from(degrees[0]) / 0.15 - 1200.0).abs() < 0.01);
    }

    #[test]
    fn hotbar_tap_slots_at_gui_scale() {
        // 854x480 GUI: bar spans x 337..517, slots 20 wide, y 458..480.
        assert_eq!(hotbar_slot(854.0, 480.0, [337.0, 470.0]), Some(0));
        assert_eq!(hotbar_slot(854.0, 480.0, [516.0, 470.0]), Some(8));
        assert_eq!(hotbar_slot(854.0, 480.0, [336.0, 470.0]), None);
        assert_eq!(hotbar_slot(854.0, 480.0, [427.0, 457.0]), None);
    }

    #[test]
    fn built_in_buttons_fire_their_labeled_actions() {
        let actions: Vec<_> = TOUCH_BUTTONS.iter().filter_map(|(_, a)| *a).collect();
        assert_eq!(
            actions,
            [
                "key.jump",
                "key.inventory",
                "key.sprint",
                "key.sneak",
                "key.use",
                "key.attack"
            ]
        );
        // Attack and use ride the triggers, not button bits.
        let mut state = PadState::default();
        state.triggers[1] = 1.0;
        assert!(touch_button_down(&state, Button::RightTrigger));
        assert!(!touch_button_down(&state, Button::LeftTrigger));
        state.set(Button::South, true);
        assert!(touch_button_down(&state, Button::South));
    }
}
