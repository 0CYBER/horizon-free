//! Controller focus targets a mod's screen registers for the controls it draws itself.

/// What a controller does with a focus target a mod registers
/// ([`crate::DrawContext::focus_target`]): the kinds the game's own screens register for their
/// sliders, list rows and tabs.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum FocusKind {
    /// A slider (`AbstractSliderButton`). A takes hold of it and lets it go, rather than clicking
    /// it (a click would jump the handle to the middle). While held, left and right click the
    /// track one GUI pixel further each step, as vanilla's arrow keys step a slider, so the mod's
    /// own press handler moves the handle.
    Slider {
        /// Where the handle is, 0 at the track's left end to 1 at its right, as drawn.
        value: f32,
        /// `[x, width]` in GUI pixels: where a click sets 0, and the width a click spans to 1.
        track: [f32; 2],
    },
    /// A list row (a world, a server, a quest): A clicks it, and Tab takes a run of rows as one
    /// stop, as vanilla's list is one widget.
    Row,
    /// A tab: the bumpers click the next or previous one, from the `selected` one.
    Tab {
        /// The tab whose page is showing.
        selected: bool,
    },
}

/// Whether `rect` (`[x, y, w, h]`) is finite with a positive width and height.
fn drawable([x, y, w, h]: [f32; 4]) -> bool {
    [x, y, w, h, x + w, y + h].iter().all(|v| v.is_finite()) && w > 0.0 && h > 0.0
}

/// [`crate::DrawContext::focus_target`]'s checks, in GUI pixels after the translation: `None`
/// for a rectangle that is not finite or has no area, or a slider whose value or track is not
/// finite or whose track has no width. Otherwise the kind, a slider's value clamped to 0..=1.
pub fn checked_focus_target(rect: [f32; 4], kind: FocusKind) -> Option<FocusKind> {
    if !drawable(rect) {
        return None;
    }
    match kind {
        FocusKind::Slider { value, track } => {
            let usable = value.is_finite() && (track[0] + track[1]).is_finite() && track[1] > 0.0;
            usable.then(|| FocusKind::Slider {
                value: value.clamp(0.0, 1.0),
                track,
            })
        }
        other => Some(other),
    }
}

/// [`crate::DrawContext::scroll_area`]'s checks: `None` for a rectangle that is not finite or has
/// no area, an amount or maximum that is not finite, or a list with nothing to scroll (a maximum
/// of 0 or less). Otherwise the amount, clamped to 0..=`max`.
pub fn checked_scroll_area(rect: [f32; 4], amount: f32, max: f32) -> Option<f32> {
    let usable = drawable(rect) && amount.is_finite() && max.is_finite() && max > 0.0;
    usable.then(|| amount.clamp(0.0, max))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: [f32; 4] = [10.0, 20.0, 150.0, 20.0];

    fn slider(value: f32, track: [f32; 2]) -> FocusKind {
        FocusKind::Slider { value, track }
    }

    /// A rectangle the focus could never land on, or a slider whose handle has nowhere to be,
    /// registers nothing; a value off the track is put back on it, and rows and tabs pass.
    #[test]
    fn focus_targets_refuse_what_cannot_be_focused_and_clamp_a_slider() {
        for rect in [
            [f32::NAN, 20.0, 150.0, 20.0],
            [10.0, f32::INFINITY, 150.0, 20.0],
            [10.0, 20.0, 0.0, 20.0],
            [10.0, 20.0, 150.0, -1.0],
            [f32::MAX, 20.0, f32::MAX, 20.0],
        ] {
            assert_eq!(checked_focus_target(rect, FocusKind::Row), None, "{rect:?}");
        }
        for kind in [
            slider(f32::NAN, [14.0, 142.0]),
            slider(0.5, [f32::NEG_INFINITY, 142.0]),
            slider(0.5, [14.0, 0.0]),
            slider(0.5, [14.0, -142.0]),
            slider(0.5, [f32::MAX, f32::MAX]),
        ] {
            assert_eq!(checked_focus_target(RECT, kind), None, "{kind:?}");
        }
        assert_eq!(
            checked_focus_target(RECT, slider(0.25, [14.0, 142.0])),
            Some(slider(0.25, [14.0, 142.0]))
        );
        assert_eq!(
            checked_focus_target(RECT, slider(1.5, [14.0, 142.0])),
            Some(slider(1.0, [14.0, 142.0]))
        );
        assert_eq!(
            checked_focus_target(RECT, slider(-0.5, [14.0, 142.0])),
            Some(slider(0.0, [14.0, 142.0]))
        );
        assert_eq!(
            checked_focus_target(RECT, FocusKind::Row),
            Some(FocusKind::Row)
        );
        let tab = FocusKind::Tab { selected: true };
        assert_eq!(checked_focus_target(RECT, tab), Some(tab));
    }

    /// A list with nothing to scroll, or numbers that aren't, registers nothing; an amount past
    /// either end is held at that end.
    #[test]
    fn scroll_areas_refuse_what_cannot_scroll_and_clamp_the_amount() {
        assert_eq!(checked_scroll_area([0.0, 0.0, 0.0, 40.0], 0.0, 30.0), None);
        assert_eq!(
            checked_scroll_area([0.0, f32::NAN, 60.0, 40.0], 0.0, 30.0),
            None
        );
        assert_eq!(checked_scroll_area(RECT, f32::NAN, 30.0), None);
        assert_eq!(checked_scroll_area(RECT, 0.0, f32::INFINITY), None);
        assert_eq!(checked_scroll_area(RECT, 0.0, 0.0), None);
        assert_eq!(checked_scroll_area(RECT, 0.0, -10.0), None);
        assert_eq!(checked_scroll_area(RECT, 12.0, 30.0), Some(12.0));
        assert_eq!(checked_scroll_area(RECT, 45.0, 30.0), Some(30.0));
        assert_eq!(checked_scroll_area(RECT, -3.0, 30.0), Some(0.0));
    }

    /// A drawing context written before these calls (a test double, a recorder) still builds,
    /// and answers that it registered nothing.
    #[test]
    fn an_older_draw_context_registers_nothing() {
        struct Older;
        impl crate::DrawContext for Older {}
        let mut draw = Older;
        assert!(!crate::DrawContext::focus_target(
            &mut draw,
            RECT,
            FocusKind::Row
        ));
        assert!(!crate::DrawContext::scroll_area(&mut draw, RECT, 0.0, 30.0));
    }
}
