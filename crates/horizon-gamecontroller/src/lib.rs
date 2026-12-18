//! Apple's GameController framework for macOS: the framework's read of a gamepad.
//!
//! Some Bluetooth gamepads (a Switch-mode pad in particular) arrive through an HID path
//! gilrs' macOS IOHID reader never sees, while Apple's GameController reads the same pad
//! fine. When a connected pad has been silent, the client adopts the first attached
//! controller and polls it once per frame; its input plays exactly like gilrs' own.
//!
//! The crate holds the mapping to a [`horizon_client_input::gamepad::PadState`] and the
//! framework's read; the read only runs on the main thread.

use horizon_client_input::gamepad::{Button, PadState};
#[cfg(target_os = "macos")]
use objc2::rc::autoreleasepool;

/// A pad's GameController input: buttons, sticks and triggers as a [`PadState`].
///
/// The stick axes pass through GameController's sign unchanged. Apple documents no sign
/// convention for them, so a pad reading upside down is a flip made here, once measured.
pub fn read_state(pad: &GamepadProfile) -> PadState {
    let mut state = PadState::default();
    for (button, down) in [
        (Button::South, pad.button_a),
        (Button::East, pad.button_b),
        (Button::West, pad.button_x),
        (Button::North, pad.button_y),
        (Button::LeftBumper, pad.left_shoulder),
        (Button::RightBumper, pad.right_shoulder),
        (Button::LeftStick, pad.left_stick_button),
        (Button::RightStick, pad.right_stick_button),
        (Button::DPadUp, pad.dpad_up),
        (Button::DPadDown, pad.dpad_down),
        (Button::DPadLeft, pad.dpad_left),
        (Button::DPadRight, pad.dpad_right),
        (Button::Start, pad.button_menu),
        (Button::Select, pad.button_options),
    ] {
        state.set(button, down);
    }
    // Triggers rest at 0 and pull to 1; `value()` is already 0..1.
    state.triggers = [pad.left_trigger, pad.right_trigger];
    // Sticks rest at 0 and lean to -1..1; a pad that overshoots still reads as a
    // full lean, the way `state_of` clamps gilrs' axes.
    state.left = [
        pad.left_stick_x.clamp(-1.0, 1.0),
        pad.left_stick_y.clamp(-1.0, 1.0),
    ];
    state.right = [
        pad.right_stick_x.clamp(-1.0, 1.0),
        pad.right_stick_y.clamp(-1.0, 1.0),
    ];
    state
}

/// One GameController controller's raw inputs, as [`read_state`] maps them.
#[derive(Clone, Copy, Default)]
pub struct GamepadProfile {
    button_a: bool,
    button_b: bool,
    button_x: bool,
    button_y: bool,
    left_shoulder: bool,
    right_shoulder: bool,
    left_stick_button: bool,
    right_stick_button: bool,
    dpad_up: bool,
    dpad_down: bool,
    dpad_left: bool,
    dpad_right: bool,
    button_menu: bool,
    button_options: bool,
    left_trigger: f32,
    right_trigger: f32,
    left_stick_x: f32,
    left_stick_y: f32,
    right_stick_x: f32,
    right_stick_y: f32,
}

impl GamepadProfile {
    /// A profile with nothing pressed and nothing moved.
    #[cfg(test)]
    fn idle() -> Self {
        Self::default()
    }
}

#[cfg(target_os = "macos")]
/// Read the first attached controller's buttons and axes, or `None` if none reports one.
/// GameController wants the main thread, which the game's poll is.
pub fn poll() -> Option<(GamepadProfile, Option<String>)> {
    let _main_thread = objc2::MainThreadMarker::new()?;
    // SAFETY: every object here is retained through the getter that returned it, and the
    // calls only read their state.
    unsafe {
        let controllers = objc2_game_controller::GCController::controllers();
        for index in 0..controllers.count() {
            let controller = controllers.objectAtIndex(index);
            // No isAttachedToDevice() check: it reports closeness to the host device,
            // not connection, and controllers() already lists connected controllers.
            if let Some(ext) = controller.extendedGamepad() {
                return Some((read_extended(&ext), describe_at(index)));
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
/// One extended gamepad's profile: every button and axis, with the elements GameController
/// guarantees present (triggers, shoulders, sticks, dpad, face buttons).
fn read_extended(pad: &objc2_game_controller::GCExtendedGamepad) -> GamepadProfile {
    // SAFETY: every element is retained through the getter that returned it and is read
    // only while this profile is being built.
    unsafe {
        let mut profile = GamepadProfile {
            left_trigger: value(&pad.leftTrigger()),
            right_trigger: value(&pad.rightTrigger()),
            left_shoulder: pressed(&pad.leftShoulder()),
            right_shoulder: pressed(&pad.rightShoulder()),
            ..GamepadProfile::default()
        };
        profile.dpad_up = pressed(&pad.dpad().up());
        profile.dpad_down = pressed(&pad.dpad().down());
        profile.dpad_left = pressed(&pad.dpad().left());
        profile.dpad_right = pressed(&pad.dpad().right());
        profile.left_stick_x = pad.leftThumbstick().xAxis().value();
        profile.left_stick_y = pad.leftThumbstick().yAxis().value();
        profile.right_stick_x = pad.rightThumbstick().xAxis().value();
        profile.right_stick_y = pad.rightThumbstick().yAxis().value();
        // The menu button is always there; options and the stick buttons may not be.
        profile.button_menu = pressed(&pad.buttonMenu());
        if let Some(button) = pad.buttonOptions() {
            profile.button_options = pressed(&button);
        }
        profile.button_a = pressed(&pad.buttonA());
        profile.button_b = pressed(&pad.buttonB());
        profile.button_x = pressed(&pad.buttonX());
        profile.button_y = pressed(&pad.buttonY());
        if let Some(button) = pad.leftThumbstickButton() {
            profile.left_stick_button = pressed(&button);
        }
        if let Some(button) = pad.rightThumbstickButton() {
            profile.right_stick_button = pressed(&button);
        }
        profile
    }
}

#[cfg(target_os = "macos")]
/// Whether a button element is down.
fn pressed(button: &objc2_game_controller::GCControllerButtonInput) -> bool {
    // SAFETY: the element is retained by its getter and only read here.
    unsafe { button.isPressed() }
}

#[cfg(target_os = "macos")]
/// A button element's analog value, clamped to 0..1.
fn value(button: &objc2_game_controller::GCControllerButtonInput) -> f32 {
    // SAFETY: the element is retained by its getter and only read here.
    unsafe { button.value().clamp(0.0, 1.0) }
}

#[cfg(target_os = "macos")]
/// The one log line when the fallback takes over, naming the controller it reads.
pub fn log_adopted(name: Option<&str>) {
    match name {
        Some(name) => {
            log::info!("Controller input via GameController (gilrs silent): {name}");
        }
        None => {
            log::info!("Controller input via GameController (gilrs silent)");
        }
    }
}

#[cfg(target_os = "macos")]
/// One attached controller's vendor name and product category ("Vendor (Category)"),
/// or `None` if that controller reports no name.
///
/// `index` addresses a controller in the same list `poll()` walks, past the
/// `isAttachedToDevice()` check.
fn describe_at(index: usize) -> Option<String> {
    // SAFETY: the object is retained through the getter that returned it; the name
    // strings are only read inside the pool they were made in, and the closure below
    // borrows nothing from outside the unsafe block.
    unsafe {
        use objc2_game_controller::GCDevice;
        let controller = objc2_game_controller::GCController::controllers().objectAtIndex(index);
        let vendor = controller.vendorName();
        let category = controller.productCategory();
        Some(autoreleasepool(|pool| {
            let category = category.to_str(pool).to_owned();
            match vendor {
                Some(vendor) => {
                    let vendor = vendor.to_str(pool).to_owned();
                    format!("{vendor} ({category})")
                }
                None => category,
            }
        }))
    }
}

#[cfg(not(target_os = "macos"))]
/// Non-macOS: the GameController framework is not here, so nothing is polled.
pub fn poll() -> Option<(GamepadProfile, Option<String>)> {
    None
}

#[cfg(not(target_os = "macos"))]
/// Non-macOS: no framework to adopt, so nothing is logged.
pub fn log_adopted(_name: Option<&str>) {}

/// The GameController backend: the engine's fallback extension point, implemented.
/// Off macOS the framework is not here, so poll() reports no pad and the fallback stays idle.
pub struct GameControllerBackend;

impl horizon_client_input::gamepad::fallback::FallbackBackend for GameControllerBackend {
    fn poll(&self) -> Option<(PadState, Option<String>)> {
        poll().map(|(profile, name)| (read_state(&profile), name))
    }

    fn log_adopted(&self, name: Option<&str>) {
        log_adopted(name)
    }
}

/// Registers the GameController fallback with the engine, before the game runs.
pub fn register() {
    if let Err(e) = horizon_client_input::gamepad::fallback::register(&GameControllerBackend) {
        log::warn!("Controller input via GameController did not register: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pad with nothing in it maps to no held button and no axis movement.
    #[test]
    fn idle_maps_to_nothing() {
        let state = read_state(&GamepadProfile::idle());
        for button in Button::ALL {
            assert!(!state.held(button), "{button:?} should be up");
        }
        assert_eq!(state.left, [0.0, 0.0]);
        assert_eq!(state.right, [0.0, 0.0]);
        assert_eq!(state.triggers, [0.0, 0.0]);
    }

    /// A pressed face button lands on its own position.
    #[test]
    fn face_buttons_map_positionally() {
        let mut profile = GamepadProfile::idle();
        profile.button_a = true;
        profile.button_b = true;
        profile.button_x = true;
        profile.button_y = true;
        let state = read_state(&profile);
        assert!(state.held(Button::South));
        assert!(state.held(Button::East));
        assert!(state.held(Button::West));
        assert!(state.held(Button::North));
    }

    /// The menu and options buttons map to Start and Select.
    #[test]
    fn menu_and_options_map_to_start_and_select() {
        let mut profile = GamepadProfile::idle();
        profile.button_menu = true;
        profile.button_options = true;
        let state = read_state(&profile);
        assert!(state.held(Button::Start));
        assert!(state.held(Button::Select));
    }

    /// The dpad maps to the four dpad buttons.
    #[test]
    fn dpad_maps_to_four_buttons() {
        let mut profile = GamepadProfile::idle();
        profile.dpad_up = true;
        profile.dpad_down = true;
        profile.dpad_left = true;
        profile.dpad_right = true;
        let state = read_state(&profile);
        assert!(state.held(Button::DPadUp));
        assert!(state.held(Button::DPadDown));
        assert!(state.held(Button::DPadLeft));
        assert!(state.held(Button::DPadRight));
    }

    /// Shoulders and thumbstick buttons map to their own buttons.
    #[test]
    fn shoulders_and_stick_buttons_map() {
        let mut profile = GamepadProfile::idle();
        profile.left_shoulder = true;
        profile.right_shoulder = true;
        profile.left_stick_button = true;
        profile.right_stick_button = true;
        let state = read_state(&profile);
        assert!(state.held(Button::LeftBumper));
        assert!(state.held(Button::RightBumper));
        assert!(state.held(Button::LeftStick));
        assert!(state.held(Button::RightStick));
    }

    /// A pulled trigger reads as its analog value on the right trigger slot.
    #[test]
    fn trigger_values_map() {
        let mut profile = GamepadProfile::idle();
        profile.left_trigger = 0.25;
        profile.right_trigger = 1.0;
        let state = read_state(&profile);
        assert_eq!(state.triggers, [0.25, 1.0]);
    }

    /// Stick axes keep their GameController sign, matching gilrs' `state_of`.
    #[test]
    fn stick_axes_keep_sign() {
        let mut profile = GamepadProfile::idle();
        profile.left_stick_x = 0.5;
        profile.left_stick_y = -1.0;
        profile.right_stick_x = -0.25;
        profile.right_stick_y = 0.75;
        let state = read_state(&profile);
        assert_eq!(state.left, [0.5, -1.0]);
        assert_eq!(state.right, [-0.25, 0.75]);
    }

    /// An axis past its range reads as a full lean, the way `state_of` clamps gilrs'.
    #[test]
    fn stick_axes_clamp_to_range() {
        let mut profile = GamepadProfile::idle();
        profile.left_stick_x = 1.5;
        profile.left_stick_y = -2.0;
        profile.right_stick_x = 0.0;
        profile.right_stick_y = -1.0;
        let state = read_state(&profile);
        assert_eq!(state.left, [1.0, -1.0]);
        assert_eq!(state.right, [0.0, -1.0]);
    }
}
