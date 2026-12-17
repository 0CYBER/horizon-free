//! Shared eye-to-box reach geometry and live guest interaction range readers.
use super::Guest;
use horizon_core::geometry::Aabb;

impl Guest {
    /// Live `minecraft:block_interaction_range` attribute (4.5 in survival, 5.0 in creative).
    pub fn block_interaction_range(&self) -> f64 {
        let otherwise = if self.creative() { 5.0 } else { 4.5 };
        self.motion
            .as_deref()
            .and_then(|m| m.attribute_value("minecraft:block_interaction_range"))
            .unwrap_or(otherwise)
    }

    /// Live `minecraft:entity_interaction_range` attribute (3.0 in survival, 5.0 in creative).
    pub fn entity_interaction_range(&self) -> f64 {
        let otherwise = if self.creative() { 5.0 } else { 3.0 };
        self.motion
            .as_deref()
            .and_then(|m| m.attribute_value("minecraft:entity_interaction_range"))
            .unwrap_or(otherwise)
    }
}

/// Closest point on the axis-aligned box `[lo, hi]` to `eye` and the squared
/// Euclidean distance from `eye` to that box (`AABB.distanceToSqr`).
pub fn eye_to_box_closest_and_distance_squared(
    eye: [f64; 3],
    lo: [f64; 3],
    hi: [f64; 3],
) -> ([f64; 3], f64) {
    let point = std::array::from_fn(|i| eye[i].clamp(lo[i], hi[i]));
    let dx = point[0] - eye[0];
    let dy = point[1] - eye[1];
    let dz = point[2] - eye[2];
    (point, dx * dx + dy * dy + dz * dz)
}

/// Squared Euclidean distance from `eye` to the axis-aligned box `[lo, hi]`.
pub fn eye_to_box_distance_squared(eye: [f64; 3], lo: [f64; 3], hi: [f64; 3]) -> f64 {
    eye_to_box_closest_and_distance_squared(eye, lo, hi).1
}

/// Squared Euclidean distance from `eye` to `bounds` (`AABB.distanceToSqr`).
pub fn eye_to_aabb_distance_squared(eye: [f64; 3], bounds: &Aabb) -> f64 {
    let (lo, hi) = (bounds.min_position(), bounds.max_position());
    eye_to_box_distance_squared(eye, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
}

/// `Player.isWithinBlockInteractionRange`: `eye` closer than `range` to the
/// box of the block at `pos` (`AABB.distanceToSqr`).
pub fn within_block_range(eye: [f64; 3], range: f64, pos: [i32; 3]) -> bool {
    let lo = [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])];
    let hi = [lo[0] + 1.0, lo[1] + 1.0, lo[2] + 1.0];
    eye_to_box_distance_squared(eye, lo, hi) < range * range
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::{Joined, PlayerSender};
    use horizon_core::geometry::Vec3;
    use std::sync::{Arc, atomic::AtomicI32, mpsc};

    #[test]
    fn eye_to_box_distance_and_guest_default_ranges() {
        let lo = [2.0, 0.0, 0.0];
        let hi = [4.0, 2.0, 2.0];
        // Inside the box: zero distance, closest point is the eye itself.
        assert_eq!(
            eye_to_box_closest_and_distance_squared([3.0, 1.0, 1.0], lo, hi),
            ([3.0, 1.0, 1.0], 0.0)
        );
        // Outside along -x face: 2 blocks away.
        assert_eq!(
            eye_to_box_closest_and_distance_squared([0.0, 1.0, 1.0], lo, hi),
            ([2.0, 1.0, 1.0], 4.0)
        );
        // Outside a corner: (2, 3, 6) -> 4 + 9 + 36 = 49.
        let bounds = Aabb::new(Vec3::new(2.0, 0.0, 0.0), Vec3::new(4.0, 2.0, 2.0));
        assert_eq!(
            eye_to_aabb_distance_squared([0.0, -3.0, -6.0], &bounds),
            49.0
        );
        // Block at [5, 0, 0] spans x in [5, 6]: eye at x=0.5 is 4.5 blocks away (strict <).
        assert!(!within_block_range([0.5, 0.5, 0.5], 4.5, [5, 0, 0]));
        assert!(within_block_range([0.5, 0.5, 0.5], 4.501, [5, 0, 0]));
        // Guest defaults without a motion body: survival 4.5/3.0, creative 5.0/5.0.
        let (tx, _rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 3,
                uuid: 3,
                name: "ReachDefaults".into(),
                properties: Vec::new(),
                info: horizon_protocol::packets::configuration::ClientInformation::new(3),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            3,
            [0.5, 64.0, 0.5],
            0,
        );
        assert_eq!(guest.block_interaction_range(), 4.5);
        assert_eq!(guest.entity_interaction_range(), 3.0);
        guest.game_mode = 1;
        assert_eq!(guest.block_interaction_range(), 5.0);
        assert_eq!(guest.entity_interaction_range(), 5.0);
    }
}
