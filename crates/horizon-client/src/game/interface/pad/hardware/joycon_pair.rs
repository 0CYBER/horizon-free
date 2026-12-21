//! Paired Nintendo Switch Joy-Con (L) and (R) exposed as two separate devices (for example on
//! Linux/SteamOS without a combined virtual grip device).
//!
//! When both halves are connected and no combined Joy-Con Grip (`057e:2008`) is present, we merge
//! them into one upright `PadState`: the left half owns the left stick and D-pad, and the right
//! half owns the right stick and face buttons. When gilrs maps a half with its bundled sideways
//! Linux SDL row (`leftx:a1,lefty:a0~` / `leftx:a1~,lefty:a0`), its stick and button axes are
//! rotated back to upright orientation.
use gilrs::{GamepadId, Gilrs};
use horizon_client::gamepad::{Button, PadState};

pub(super) const NINTENDO_VID: u16 = 0x057e;
pub(super) const JOYCON_LEFT_PID: u16 = 0x2006;
pub(super) const JOYCON_RIGHT_PID: u16 = 0x2007;
pub(super) const JOYCON_GRIP_PID: u16 = 0x2008;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Half {
    Left,
    Right,
}

/// Which half of a split Joy-Con pair a device is, by USB/Bluetooth VID:PID.
pub(super) fn role(vendor: Option<u16>, product: Option<u16>) -> Option<Half> {
    match (vendor, product) {
        (Some(NINTENDO_VID), Some(JOYCON_LEFT_PID)) => Some(Half::Left),
        (Some(NINTENDO_VID), Some(JOYCON_RIGHT_PID)) => Some(Half::Right),
        _ => None,
    }
}

/// Deterministically pairs Left and Right Joy-Con IDs in sorted order, independent of which
/// half is active, returning `(left_id, right_id)` if `active` belongs to a pair and no combined
/// Joy-Con Grip (`057e:2008`) is present.
pub(super) fn pair_from_devices<Id: Eq + Copy>(
    devices: impl IntoIterator<Item = (Id, Option<u16>, Option<u16>)>,
    active: Id,
    key_of: impl Fn(Id) -> usize,
) -> Option<(Id, Id)> {
    let mut lefts = Vec::new();
    let mut rights = Vec::new();
    for (id, vendor, product) in devices {
        if (vendor, product) == (Some(NINTENDO_VID), Some(JOYCON_GRIP_PID)) {
            return None;
        }
        match role(vendor, product) {
            Some(Half::Left) => lefts.push(id),
            Some(Half::Right) => rights.push(id),
            None => {}
        }
    }
    lefts.sort_unstable_by_key(|&id| key_of(id));
    rights.sort_unstable_by_key(|&id| key_of(id));
    lefts
        .into_iter()
        .zip(rights)
        .find(|&(l, r)| l == active || r == active)
}

/// If `active` is one half of a split Joy-Con pair and the matching opposite half is connected
/// (with no combined Joy-Con Grip present), returns `(left_id, right_id)`.
pub(super) fn pair_ids(active: GamepadId, gilrs: &Gilrs) -> Option<(GamepadId, GamepadId)> {
    let pad = gilrs.connected_gamepad(active)?;
    role(pad.vendor_id(), pad.product_id())?;
    pair_from_devices(
        gilrs
            .gamepads()
            .map(|(id, other)| (id, other.vendor_id(), other.product_id())),
        active,
        usize::from,
    )
}

/// Whether `a` and `b` belong to the same logical controller (either the same device or opposite
/// halves of an active split Joy-Con pair).
pub(super) fn same_pair(a: GamepadId, b: GamepadId, gilrs: &Gilrs) -> bool {
    a == b || pair_ids(a, gilrs).is_some_and(|(left, right)| b == left || b == right)
}

/// Undo the 90° counter-clockwise sideways rotation of the Left Joy-Con Linux SDL row after
/// `sdl_row::sticks` has restored the `~` sign flip on `lefty`.
///
/// The row maps `leftx:a1, lefty:a0~`, and gilrs negates `LeftStickY`, so after `sdl_row`:
/// `stick[0] = +a1 = -upright_y` and `stick[1] = +a0 = +upright_x`.
fn unrotate_left_linux(stick: [f32; 2]) -> [f32; 2] {
    [stick[1], -stick[0]]
}

/// Undo the 90° clockwise sideways rotation of the Right Joy-Con Linux SDL row after
/// `sdl_row::sticks` has restored the `~` sign flip on `leftx`.
///
/// The row maps `leftx:a1~, lefty:a0`, and gilrs negates `LeftStickY`, so after `sdl_row`:
/// `stick[0] = -a1 = +upright_y` and `stick[1] = -a0 = -upright_x`.
fn unrotate_right_linux(stick: [f32; 2]) -> [f32; 2] {
    [-stick[1], stick[0]]
}

/// Combine separate Left and Right Joy-Con states into a single upright controller state.
pub(super) fn merge(
    left: &PadState,
    right: &PadState,
    left_sdl_linux: bool,
    right_sdl_linux: bool,
) -> PadState {
    let mut out = PadState {
        left: if left_sdl_linux {
            unrotate_left_linux(left.left)
        } else {
            left.left
        },
        right: if right_sdl_linux {
            unrotate_right_linux(right.left)
        } else if right.right != [0.0; 2] {
            right.right
        } else {
            right.left
        },
        triggers: [
            left.triggers[0].max(left.triggers[1]),
            right.triggers[0].max(right.triggers[1]),
        ],
        ..Default::default()
    };

    // Left Joy-Con directional buttons.
    if left_sdl_linux {
        // Sideways 90° CCW rotation of the upright D-pad:
        // upright Up -> sideways Left (West), Left -> Bottom (South),
        // Down -> Right (East), Right -> Top (North).
        out.set(
            Button::DPadUp,
            left.held(Button::West) || left.held(Button::DPadUp),
        );
        out.set(
            Button::DPadLeft,
            left.held(Button::South) || left.held(Button::DPadLeft),
        );
        out.set(
            Button::DPadDown,
            left.held(Button::East) || left.held(Button::DPadDown),
        );
        out.set(
            Button::DPadRight,
            left.held(Button::North) || left.held(Button::DPadRight),
        );
    } else {
        for button in [
            Button::DPadUp,
            Button::DPadDown,
            Button::DPadLeft,
            Button::DPadRight,
        ] {
            out.set(button, left.held(button));
        }
    }

    // Right Joy-Con face buttons.
    if right_sdl_linux {
        // Sideways 90° CW rotation of the upright diamond:
        // upright South (B) -> sideways Left (West), East (A) -> Bottom (South),
        // North (X) -> Right (East), West (Y) -> Top (North).
        out.set(Button::South, right.held(Button::West));
        out.set(Button::East, right.held(Button::South));
        out.set(Button::North, right.held(Button::East));
        out.set(Button::West, right.held(Button::North));
    } else {
        for button in [Button::South, Button::East, Button::West, Button::North] {
            out.set(button, right.held(button));
        }
    }

    out.set(
        Button::LeftStick,
        left.held(Button::LeftStick) || left.held(Button::RightStick),
    );
    out.set(
        Button::RightStick,
        right.held(Button::LeftStick) || right.held(Button::RightStick),
    );
    out.set(Button::Select, left.held(Button::Select));
    out.set(Button::Start, right.held(Button::Start));
    out.set(
        Button::LeftBumper,
        left.held(Button::LeftBumper) || left.held(Button::RightBumper),
    );
    out.set(
        Button::RightBumper,
        right.held(Button::LeftBumper) || right.held(Button::RightBumper),
    );

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_left_and_right_joycons_only() {
        assert_eq!(
            role(Some(NINTENDO_VID), Some(JOYCON_LEFT_PID)),
            Some(Half::Left)
        );
        assert_eq!(
            role(Some(NINTENDO_VID), Some(JOYCON_RIGHT_PID)),
            Some(Half::Right)
        );
        assert_eq!(role(Some(NINTENDO_VID), Some(JOYCON_GRIP_PID)), None);
        assert_eq!(role(Some(0x045e), Some(JOYCON_LEFT_PID)), None);
    }

    #[test]
    fn merges_linux_sideways_sticks_to_separate_upright_sticks() {
        // Pushing left stick upright-forward (+y): raw a1 = -1 -> stick[0] = -1.
        // Pushing left stick upright-right (+x): raw a0 = +1 -> stick[1] = +1.
        let left = PadState {
            left: [-1.0, 0.5],
            ..Default::default()
        };

        // Pushing right stick upright-forward (+y): raw a1 = -1 -> stick[0] = +1.
        // Pushing right stick upright-right (+x): raw a0 = +1 -> stick[1] = -1.
        let right = PadState {
            left: [0.75, -0.25],
            ..Default::default()
        };

        let merged = merge(&left, &right, true, true);
        assert_eq!(merged.left, [0.5, 1.0]);
        assert_eq!(merged.right, [0.25, 0.75]);
    }

    #[test]
    fn merges_non_linux_sticks_without_rotation() {
        let left = PadState {
            left: [0.2, 0.8],
            ..Default::default()
        };

        let right = PadState {
            left: [-0.4, 0.6],
            ..Default::default()
        };

        let merged = merge(&left, &right, false, false);
        assert_eq!(merged.left, [0.2, 0.8]);
        assert_eq!(merged.right, [-0.4, 0.6]);
    }

    #[test]
    fn unrotates_left_dpad_and_right_face_buttons_on_linux_sdl() {
        let mut left = PadState::default();
        left.set(Button::West, true); // upright Up
        left.set(Button::South, true); // upright Left
        left.set(Button::LeftStick, true);
        left.set(Button::Select, true);

        let mut right = PadState::default();
        right.set(Button::West, true); // upright South (B)
        right.set(Button::East, true); // upright North (X)
        right.set(Button::LeftStick, true);
        right.set(Button::Start, true);

        let merged = merge(&left, &right, true, true);
        assert!(merged.held(Button::DPadUp));
        assert!(merged.held(Button::DPadLeft));
        assert!(!merged.held(Button::DPadDown));
        assert!(!merged.held(Button::DPadRight));
        assert!(merged.held(Button::South));
        assert!(merged.held(Button::North));
        assert!(!merged.held(Button::East));
        assert!(!merged.held(Button::West));
        assert!(merged.held(Button::LeftStick));
        assert!(merged.held(Button::RightStick));
        assert!(merged.held(Button::Select));
        assert!(merged.held(Button::Start));
    }

    #[test]
    fn pairing_is_symmetric_and_deterministic_with_two_left_halves() {
        let devs = [
            (2u32, Some(NINTENDO_VID), Some(JOYCON_LEFT_PID)),
            (1u32, Some(NINTENDO_VID), Some(JOYCON_LEFT_PID)),
            (3u32, Some(NINTENDO_VID), Some(JOYCON_RIGHT_PID)),
        ];
        // Sorted lefts: [1, 2], sorted rights: [3] -> only (1, 3) pairs.
        assert_eq!(pair_from_devices(devs, 1, |id| id as usize), Some((1, 3)));
        assert_eq!(pair_from_devices(devs, 3, |id| id as usize), Some((1, 3)));
        assert_eq!(pair_from_devices(devs, 2, |id| id as usize), None);
    }

    #[test]
    fn grip_device_disables_split_pairing() {
        let devs = [
            (1u32, Some(NINTENDO_VID), Some(JOYCON_LEFT_PID)),
            (2u32, Some(NINTENDO_VID), Some(JOYCON_RIGHT_PID)),
            (3u32, Some(NINTENDO_VID), Some(JOYCON_GRIP_PID)),
        ];
        assert_eq!(pair_from_devices(devs, 1, |id| id as usize), None);
    }
}
