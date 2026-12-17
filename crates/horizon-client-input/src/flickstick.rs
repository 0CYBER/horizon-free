//! Flick stick: the right stick as a compass.
//!
//! Pushed to a direction, the stick turns the view at once by the angle
//! between that direction and where it pointed last, taken the short way
//! round: a flick of a quarter turn turns the view a quarter, and a flick
//! across the seam (350 degrees to 10) turns 20, never 340. Letting the stick
//! go re-arms it, so the next flick is measured from straight ahead again.
//! The stick's tilt also leans the view up or down at the ordinary look
//! speed.
//!
//! It is Horizon's own option (vanilla 26.3 has no gamepad input), off by
//! default: with it off the right stick turns the view as it always did
//! (`gamepad::look_delta`).

use crate::gamepad::{self, PadSettings};

/// The direction `stick` points, in degrees clockwise from forward (up):
/// 90 is right, 180 back, 270 left. `None` at rest.
pub fn angle(stick: [f32; 2]) -> Option<f32> {
    let len = (stick[0] * stick[0] + stick[1] * stick[1]).sqrt();
    if !len.is_finite() || len == 0.0 {
        return None;
    }
    Some(stick[0].atan2(stick[1]).to_degrees().rem_euclid(360.0))
}

/// The shortest signed turn from `from` to `to`, in degrees, in (-180, 180]:
/// exactly half way round goes clockwise.
pub fn shortest_turn(from: f32, to: f32) -> f32 {
    let turn = (to - from + 180.0).rem_euclid(360.0) - 180.0;
    if turn == -180.0 { 180.0 } else { turn }
}

/// The flick stick's state: the angle the stick pointed at the last frame it
/// was pushed.
#[derive(Clone, Debug, Default)]
pub struct FlickStick {
    last: Option<f32>,
}

impl FlickStick {
    /// Forget the last angle: the next flick turns from straight ahead. Called
    /// while the stick rests and whenever flick stick is off.
    pub fn rest(&mut self) {
        self.last = None;
    }

    /// Track the stick without turning: the next turn measures from where it
    /// points now, so a stick held across a menu or focus gap is not a flick.
    pub fn track(&mut self, stick: [f32; 2], deadzone: f32) {
        self.last = angle(gamepad::radial(stick, deadzone));
    }

    /// The `(yaw, pitch)` turn in degrees for the right stick over `seconds`:
    /// yaw from the stick's angle, pitch from its tilt, positive pitch looking
    /// down as in `gamepad::look_delta`. `scoping` (a spyglass) slows it as it
    /// does the ordinary look.
    pub fn turn(
        &mut self,
        stick: [f32; 2],
        settings: &PadSettings,
        seconds: f32,
        scoping: bool,
    ) -> (f32, f32) {
        let v = gamepad::radial(stick, settings.look_deadzone);
        let Some(to) = angle(v) else {
            self.rest();
            return (0.0, 0.0);
        };
        // The first frame off centre measures from forward: a flick right is a
        // quarter turn right.
        let from = self.last.unwrap_or(0.0);
        self.last = Some(to);
        // 0.5 is the stick's own angle, 1 twice it. The flick setting scales
        // the turn, while the tilt keeps the ordinary look sensitivity.
        let yaw_speed = settings.flick_stick_sensitivity * 2.0;
        let pitch_speed = settings.look_sensitivity * 2.0;
        let tilt = (v[0] * v[0] + v[1] * v[1]).sqrt();
        let x = if settings.invert_x { -1.0 } else { 1.0 };
        let y = v[1] * if settings.invert_y { -1.0 } else { 1.0 };
        let yaw = shortest_turn(from, to) * yaw_speed * x;
        let pitch = -(y
            * tilt
            * gamepad::PITCH_SPEED
            * pitch_speed
            * seconds
            * if scoping { 0.25 } else { 1.0 });
        (yaw, pitch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(sensitivity: f32) -> PadSettings {
        let mut settings = PadSettings::default();
        settings.flick_stick_sensitivity = sensitivity;
        settings
    }

    #[test]
    fn the_stick_angle_runs_clockwise_from_forward() {
        let at = |stick: [f32; 2], degrees: f32| {
            let found = angle(stick).expect("pushed");
            assert!((found - degrees).abs() < 0.001, "{stick:?}: {found}");
        };
        at([0.0, 1.0], 0.0);
        at([1.0, 0.0], 90.0);
        at([0.0, -1.0], 180.0);
        at([-1.0, 0.0], 270.0);
        assert_eq!(angle([0.0, 0.0]), None);
    }

    #[test]
    fn a_turn_takes_the_short_way_round() {
        assert_eq!(shortest_turn(350.0, 10.0), 20.0);
        assert_eq!(shortest_turn(10.0, 350.0), -20.0);
        assert_eq!(shortest_turn(0.0, 90.0), 90.0);
        assert_eq!(shortest_turn(270.0, 0.0), 90.0);
        // Half way round either way is the same turn: it goes clockwise.
        assert_eq!(shortest_turn(0.0, 180.0), 180.0);
        assert_eq!(shortest_turn(180.0, 0.0), 180.0);
        assert_eq!(shortest_turn(90.0, 90.0), 0.0);
    }

    #[test]
    fn flicks_add_up_and_rest_rearms_them() {
        let s = settings(0.5);
        let mut flick = FlickStick::default();
        // Forward to right: a quarter turn right.
        assert!((flick.turn([1.0, 0.0], &s, 0.0, false).0 - 90.0).abs() < 0.001);
        // Right to back: another quarter.
        assert!((flick.turn([0.0, -1.0], &s, 0.0, false).0 - 90.0).abs() < 0.001);
        // Held still: no more turning.
        assert_eq!(flick.turn([0.0, -1.0], &s, 0.0, false).0, 0.0);
        // Let go and flick right again: from straight ahead again.
        flick.turn([0.0, 0.0], &s, 0.0, false);
        assert!((flick.turn([1.0, 0.0], &s, 0.0, false).0 - 90.0).abs() < 0.001);
    }

    #[test]
    fn a_flick_across_the_seam_turns_a_little() {
        let s = settings(0.5);
        let at = |degrees: f32| {
            let radians = degrees.to_radians();
            [radians.sin(), radians.cos()]
        };
        let mut flick = FlickStick::default();
        flick.turn(at(-1.0), &s, 0.0, false);
        let turn = flick.turn(at(1.0), &s, 0.0, false).0;
        assert!((turn - 2.0).abs() < 0.01, "{turn}");
    }

    #[test]
    fn sensitivity_scales_the_turn() {
        let mut full = FlickStick::default();
        let mut half = FlickStick::default();
        let back = [0.0, -1.0];
        assert!((full.turn(back, &settings(0.5), 0.0, false).0 - 180.0).abs() < 0.001);
        assert!((half.turn(back, &settings(0.25), 0.0, false).0 - 90.0).abs() < 0.001);
    }

    #[test]
    fn the_tilt_uses_the_ordinary_look_sensitivity() {
        let mut s = settings(0.25);
        s.look_sensitivity = 0.5;
        let pitch = FlickStick::default().turn([0.0, 1.0], &s, 0.02, false).1;
        let expected = -gamepad::PITCH_SPEED * 2.0 * 0.5 * 0.02;
        assert!((pitch - expected).abs() < 0.001, "{pitch}");
    }

    #[test]
    fn tracking_a_held_stick_is_not_a_flick() {
        let s = settings(0.5);
        let mut flick = FlickStick::default();
        flick.track([1.0, 0.0], s.look_deadzone);
        assert_eq!(flick.turn([1.0, 0.0], &s, 0.0, false).0, 0.0);
        // After it rests, the next push is a normal flick from forward.
        flick.track([0.0, 0.0], s.look_deadzone);
        assert!((flick.turn([1.0, 0.0], &s, 0.0, false).0 - 90.0).abs() < 0.001);
    }

    #[test]
    fn inverting_x_turns_a_flick_the_other_way() {
        let mut s = settings(0.5);
        s.invert_x = true;
        let yaw = FlickStick::default().turn([1.0, 0.0], &s, 0.0, false).0;
        assert!((yaw + 90.0).abs() < 0.001, "{yaw}");
    }

    #[test]
    fn the_tilt_pitches_and_scales_with_time() {
        let s = settings(0.5);
        let mut one = FlickStick::default();
        let mut two = FlickStick::default();
        // Pushed forward the view leans up (pitch negative looks up).
        let short = one.turn([0.0, 1.0], &s, 0.01, false).1;
        let long = two.turn([0.0, 1.0], &s, 0.02, false).1;
        assert!(short < 0.0);
        assert!((long - 2.0 * short).abs() < 0.001);
        // A flick to the side doesn't pitch.
        let mut side = FlickStick::default();
        assert_eq!(side.turn([1.0, 0.0], &s, 0.02, false).1, 0.0);
        // A spyglass slows it.
        let mut scoped = FlickStick::default();
        let scoped_pitch = scoped.turn([0.0, 1.0], &s, 0.02, true).1;
        assert!((scoped_pitch - long * 0.25).abs() < 0.001);
        // Inverted, it leans the other way.
        let mut inverted = settings(0.5);
        inverted.invert_y = true;
        let mut other = FlickStick::default();
        assert!((other.turn([0.0, 1.0], &inverted, 0.02, false).1 + long).abs() < 0.001);
    }
}
