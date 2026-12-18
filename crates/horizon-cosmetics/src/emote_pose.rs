//! Applying an emote to animated bones and deciding when the playing emote has changed.

use crate::{Playing, Pose};
use std::sync::Arc;

/// Applies the playing emote to animated bones. Returns false once the emote is over.
pub fn apply_pose(playing: &Playing, age: f32, at_rest: &[Pose; 6], poses: &mut [Pose; 6]) -> bool {
    let (Some(emote), Some((t, weight))) = (&playing.item.emote, playing.at(age)) else {
        return false;
    };
    emote.pose_body(t, weight, at_rest, poses);
    true
}

/// Returns the replacement for a changed emote. `None` keeps the current pose, while
/// `Some(None)` clears it.
pub fn replacement(now: Option<&Playing>, next: Option<Playing>) -> Option<Option<Playing>> {
    let same = match (now, &next) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            Arc::ptr_eq(&a.item, &b.item) && a.start == b.start && a.stop == b.stop
        }
        _ => false,
    };
    (!same).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Item;

    #[test]
    fn an_emote_poses_the_body_over_the_animation_until_it_ends() {
        // The right arm up to 90° about z at tick 10, the body hopping 4 px.
        let item = Item::parse(
            br#"{"format": 1, "id": "up", "slot": "emote", "parts": [],
                "emote": {"length": 20, "blend": 0, "tracks": [
                  {"part": "right_arm", "keys": [{"t": 10, "rotation": [0, 0, 90]}]},
                  {"part": "root", "keys": [{"t": 0, "offset": [0, -4, 0]}]}]}}"#,
        )
        .unwrap();
        let rest = |x: f32, y: f32| [x, y, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let mut at_rest = [rest(0.0, 0.0); 6];
        at_rest[2] = rest(-5.0, 2.0);
        // What the walk animation did: the head looks aside, the arm swings.
        let mut poses = at_rest;
        poses[0][4] = 0.4;
        poses[2][3] = 0.7;
        let playing = Playing {
            item: Arc::new(item),
            start: 100.0,
            stop: None,
        };
        assert!(apply_pose(&playing, 110.0, &at_rest, &mut poses));
        let arm = poses[2];
        assert!(
            (arm[5] - std::f32::consts::FRAC_PI_2).abs() < 1e-5 && arm[3].abs() < 1e-5,
            "{arm:?}"
        );
        assert!((arm[0] + 5.0).abs() < 1e-5 && (arm[1] - (2.0 - 4.0)).abs() < 1e-5);
        // The head keeps looking aside, lifted with the body.
        let head = poses[0];
        assert!((head[4] - 0.4).abs() < 1e-5 && (head[1] + 4.0).abs() < 1e-5);
        // Past its end the emote poses nothing.
        assert!(!apply_pose(&playing, 125.0, &at_rest, &mut poses));
    }
}
