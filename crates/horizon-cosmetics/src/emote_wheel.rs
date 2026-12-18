//! Geometry and timing for the emote wheel.

use std::time::Duration;

/// Emotes on the wheel.
pub const SLOTS: usize = 8;
/// The ring, in GUI pixels from the middle; inside `INNER` nothing is hovered.
pub const INNER: f32 = 30.0;
pub const OUTER: f32 = 92.0;
/// Held at least this long, releasing the key plays what is hovered (or closes); a tap leaves the
/// wheel open.
pub const HOLD: Duration = Duration::from_millis(250);

/// The slice under a point `(dx, dy)` from the middle (GUI pixels, y down) of a wheel of `n`:
/// slice 0 is straight up, then clockwise. None in the dead middle or past the ring.
pub fn slice_at(dx: f32, dy: f32, n: usize) -> Option<usize> {
    let r = dx.hypot(dy);
    if n == 0 || r < INNER || r > OUTER * 1.6 {
        return None;
    }
    let turn = std::f32::consts::TAU / n as f32;
    // Clockwise from up, centred on each slice.
    let angle = (dx.atan2(-dy) + turn / 2.0).rem_euclid(std::f32::consts::TAU);
    Some(((angle / turn) as usize).min(n - 1))
}

/// A point at `radius` and `angle` (radians clockwise from up) around `(cx, cy)`.
pub fn at(cx: f32, cy: f32, radius: f32, angle: f32) -> [f32; 2] {
    [cx + radius * angle.sin(), cy - radius * angle.cos()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_go_clockwise_from_the_top_with_a_dead_middle() {
        // Eight slices: up, up-right, right... each centred on its direction.
        assert_eq!(slice_at(0.0, -60.0, 8), Some(0));
        assert_eq!(slice_at(42.0, -42.0, 8), Some(1));
        assert_eq!(slice_at(60.0, 0.0, 8), Some(2));
        assert_eq!(slice_at(0.0, 60.0, 8), Some(4));
        assert_eq!(slice_at(-60.0, 0.0, 8), Some(6));
        // Just left of up is still the top slice; a bit more is the last.
        assert_eq!(slice_at(-10.0, -60.0, 8), Some(0));
        assert_eq!(slice_at(-35.0, -60.0, 8), Some(7));
        // The middle and far away: nothing. No emotes: nothing.
        assert_eq!(slice_at(5.0, 5.0, 8), None);
        assert_eq!(slice_at(0.0, -400.0, 8), None);
        assert_eq!(slice_at(0.0, -60.0, 0), None);
        // Two: top and bottom halves.
        assert_eq!(slice_at(50.0, -10.0, 2), Some(0));
        assert_eq!(slice_at(50.0, 10.0, 2), Some(1));
    }
}
