//! Native float-table view direction and horizontal blocking angle arithmetic.
use horizon_core::geometry::{Vec3, trig};

/// The connected game's Mth table indexing, used only for predicted movement.
#[derive(Clone, Copy, Debug, Default)]
pub enum MovementTrig {
    #[default]
    Rounded,
    Truncated,
    TruncatedFloat,
}

impl MovementTrig {
    pub fn sin_cos(self, degrees: f32) -> (f32, f32) {
        let angle = degrees * trig::DEG_TO_RAD;
        match self {
            Self::Rounded => trig::sin_cos(f64::from(angle)),
            Self::Truncated => trig::sin_cos_26_3(f64::from(angle)),
            Self::TruncatedFloat => trig::sin_cos_1_21_10(angle),
        }
    }

    pub fn view_vector(self, pitch: f32, yaw: f32) -> Vec3 {
        let (sy, cy) = self.sin_cos(-yaw);
        let (sp, cp) = self.sin_cos(pitch);
        Vec3::new(f64::from(sy * cp), f64::from(-sp), f64::from(cy * cp))
    }

    /// TridentItem.releaseUsing takes positive yaw for cosine, unlike the view
    /// vector. Normalize and scale in floats before widening for Entity.push.
    pub fn riptide_push(self, pitch: f32, yaw: f32, strength: f32) -> Vec3 {
        let (sy, cy) = self.sin_cos(yaw);
        let (sp, cp) = self.sin_cos(pitch);
        let (x, y, z) = (-sy * cp, -sp, cy * cp);
        let scale = strength / (x * x + y * y + z * z).sqrt();
        Vec3::new(
            f64::from(x * scale),
            f64::from(y * scale),
            f64::from(z * scale),
        )
    }
}
pub fn view_vector(pitch: f32, yaw: f32) -> Vec3 {
    MovementTrig::default().view_vector(pitch, yaw)
}
pub fn riptide_push(pitch: f32, yaw: f32, strength: f32) -> Vec3 {
    MovementTrig::default().riptide_push(pitch, yaw, strength)
}
/// Java Math.acos comparisons use the pinned pure-Rust implementation. The
/// platform C-library acos is not bit-identical to the reference JVM.
pub fn acos(value: f64) -> f64 {
    libm::acos(value)
}
pub fn blocking_angle(source: Vec3, position: Vec3, head_yaw: f32) -> f64 {
    let view = view_vector(0.0, head_yaw);
    let delta = source.subtract(position);
    let horizontal = Vec3::new(delta.x, 0.0, delta.z).normalize();
    acos(horizontal.dot(view))
}
/// Native no-source-position fallback widens the float PI constant to double.
pub const BLOCKING_FALLBACK_ANGLE: f64 = std::f32::consts::PI as f64;
