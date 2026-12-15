#![cfg(any(test, feature = "horizon-extras"))]
//! Horizon's optional macOS Shift+scroll hotbar fix (MC-266429,
//! `macosShiftHotbarScrollFix` in `horizon-extras.txt`).
//!
//! On macOS, holding Shift turns a vertical wheel scroll into a horizontal one
//! with the same sign, because the system swaps the axes for scroll views.
//! Vanilla then negates a horizontal-only scroll, so the hotbar moves
//! backwards. When this Horizon fix is enabled (macOS with `horizon-extras`
//! only), a horizontal-only scroll while Shift is held keeps its sign. Every
//! other case keeps vanilla's wheel value.

/// The wheel value passed to the hotbar or the spectator menu for whole steps
/// `(x, y)`: vertical steps win, and a horizontal-only scroll keeps its sign
/// when Shift is held and the fix is enabled; otherwise it is negated as in
/// vanilla.
#[cfg(any(test, target_os = "macos"))]
pub(super) fn adjusted_wheel(x: i32, y: i32, shift_held: bool, fix_enabled: bool) -> i32 {
    if y != 0 {
        return y;
    }
    if fix_enabled && shift_held { x } else { -x }
}

#[cfg(test)]
mod tests {
    use super::adjusted_wheel;

    #[test]
    fn macos_shift_fix_inverts_only_the_swapped_horizontal_scroll() {
        // MC-266429: a wheel scroll down is a vertical step of -1. macOS with
        // Shift held reports it as a horizontal step of -1 instead, and vanilla
        // negates a horizontal-only scroll, so the slot moves backwards.
        let down = -1;
        let up = 1;
        // Off by default (and without Shift), vanilla's negated horizontal
        // value stands.
        for (shift, enabled) in [(false, true), (true, false), (false, false)] {
            assert_eq!(
                adjusted_wheel(down, 0, shift, enabled),
                1,
                "{shift} {enabled}"
            );
            assert_eq!(
                adjusted_wheel(up, 0, shift, enabled),
                -1,
                "{shift} {enabled}"
            );
        }
        // On, with Shift held: the swapped scroll keeps its sign, so it reads
        // exactly like the vertical scroll it came from.
        assert_eq!(adjusted_wheel(down, 0, true, true), down);
        assert_eq!(adjusted_wheel(up, 0, true, true), up);
        assert_eq!(
            horizon_client::mouse::ScrollWheelHandler::next_selection(
                f64::from(adjusted_wheel(down, 0, true, true)),
                4,
                9,
            ),
            5,
            "scrolling down with Shift held moves to the next slot"
        );
        assert_eq!(
            horizon_client::mouse::ScrollWheelHandler::next_selection(
                f64::from(adjusted_wheel(down, 0, true, false)),
                4,
                9,
            ),
            3,
            "with the fix off the same scroll is vanilla's, backwards"
        );
        // A scroll with a vertical part is vanilla's whatever the fix says.
        assert_eq!(adjusted_wheel(down, up, true, true), up);
        assert_eq!(adjusted_wheel(up, down, true, true), down);
        assert_eq!(adjusted_wheel(0, 0, true, true), 0);
    }
}
