//! Player-side leash geometry for the renderer.
use horizon_core::geometry::Vec3;

/// `Player.getRopeHoldPosition` when fall-flying or spinning. Roll the hand
/// offset by the signed horizontal angle between velocity and view before
/// the caller rotates it by pitch and body yaw.
pub fn flight_offset(hand_dir: f64, movement: Vec3, look: Vec3) -> glam::DVec3 {
    let speed_len = movement.x * movement.x + movement.z * movement.z;
    let look_len = look.x * look.x + look.z * look.z;
    let z_rot = if speed_len > 0.0 && look_len > 0.0 {
        let dot = (movement.x * look.x + movement.z * look.z) / (speed_len * look_len).sqrt();
        let sign = movement.x * look.z - movement.z * look.x;
        // Math.signum: 0 for 0.
        let signum = if sign > 0.0 {
            1.0
        } else if sign < 0.0 {
            -1.0
        } else {
            0.0
        };
        f64::from((signum * horizon_core::jmath::acos(dot)) as f32)
    } else {
        0.0
    };
    // Vec3(xOff, -0.11, 0.85).zRot(-zRot).xRot(-xRot).yRot(-yRot).
    let v = glam::DVec3::new(0.22 * hand_dir, -0.11, 0.85);
    let (s, c) = ((-z_rot).sin(), (-z_rot).cos());
    glam::DVec3::new(v.x * c + v.y * s, v.y * c - v.x * s, v.z)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flight_roll_follows_the_turn_and_ignores_vertical_velocity() {
        let look = Vec3::new(0.0, 0.0, 1.0);
        let still = flight_offset(1.0, Vec3::new(0.0, -2.0, 0.0), look);
        assert_eq!(still, glam::DVec3::new(0.22, -0.11, 0.85));
        for direction in [-1.0, 1.0] {
            let moving = flight_offset(1.0, Vec3::new(direction, -2.0, 0.0), look);
            let expected = glam::DVec3::new(0.11 * direction, 0.22 * direction, 0.85);
            assert!((moving - expected).length() < 1e-6);
        }
    }
}
