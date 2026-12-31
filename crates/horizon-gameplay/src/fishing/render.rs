//! Pure fishing bobber & fishing line geometry helpers (`FishingHookRenderer`).

use horizon_client::{gizmos::Line, hud::Rect, mesher::Vertex, mobs::Mob};
use horizon_core::geometry::{Vec3, trig};

/// `FishingHookRenderer.getPlayerHandPos` outside first person: beside the
/// body, turned by the body yaw. The hand offsets (`0.35`, `0.8`, `0.45`)
/// scale with the player's `minecraft:scale` (`LivingEntity.getScale`);
/// the crouch dip does not.
pub fn rod_hand_offset(invert: f32, body_yaw: f32, crouching: bool, scale: f32) -> glam::DVec3 {
    let scale = f64::from(scale);
    let angle = f64::from(body_yaw * (std::f64::consts::PI / 180.0) as f32);
    let (sin, cos) = (f64::from(trig::sin(angle)), f64::from(trig::cos(angle)));
    let right = f64::from(invert) * 0.35 * scale;
    let crouch = if crouching && !horizon_client::mobs::anim::legacy_crouch_pose() {
        -0.1875
    } else {
        0.0
    };
    glam::DVec3::new(
        -cos * right - sin * (0.8 * scale),
        crouch - 0.45 * scale,
        -sin * right + cos * (0.8 * scale),
    )
}

/// `FishingHookRenderer.getPlayerHandPos` in first person: on the near plane,
/// rotated by swing.
pub fn first_person_rod_hand(
    eye: glam::DVec3,
    forward: glam::DVec3,
    fov: f32,
    size: [u32; 2],
    invert: f32,
    swing: f32,
) -> glam::DVec3 {
    let aspect = f64::from(size[0]) / f64::from(size[1].max(1));
    let height = (f64::from(fov * (std::f64::consts::PI / 180.0) as f32) / 2.0).tan() * 0.05;
    let left = -forward.cross(glam::DVec3::Y).normalize_or_zero();
    let up = forward.cross(left).normalize_or_zero();
    let point = forward * 0.05 + up * (height * -0.1)
        - left * (height * aspect * f64::from(invert * 0.525));
    let point = point * (960.0 / f64::from(fov));
    let (s, c) = (
        f64::from(trig::sin(f64::from(swing * 0.5))),
        f64::from(trig::cos(f64::from(swing * 0.5))),
    );
    let point = glam::DVec3::new(
        point.x * c + point.z * s,
        point.y,
        point.z * c - point.x * s,
    );
    let (s, c) = (
        f64::from(trig::sin(f64::from(-swing * 0.7))),
        f64::from(trig::cos(f64::from(-swing * 0.7))),
    );
    let point = glam::DVec3::new(
        point.x,
        point.y * c + point.z * s,
        point.z * c - point.y * s,
    );
    eye + point
}

/// FishingHookRenderer: 16 sagging line segments per `(hook, hand)` pair.
pub fn fishing_line_segments(
    ends: impl IntoIterator<Item = (glam::DVec3, glam::DVec3)>,
    width: f32,
) -> Vec<Line> {
    let mut lines = Vec::new();
    for (hook, hand) in ends {
        let offset = (hand - (hook + glam::DVec3::new(0.0, 0.25, 0.0))).as_vec3();
        let point = |a: f32| {
            let y = offset.y * (a * a + a) * 0.5 + 0.25;
            hook + glam::Vec3::new(offset.x * a, y, offset.z * a).as_dvec3()
        };
        lines.extend((0..16).map(|i| Line {
            start: point(i as f32 / 16.0).to_array(),
            end: point((i + 1) as f32 / 16.0).to_array(),
            color: 0xFF00_0000,
            width,
        }));
    }
    lines
}

/// Emit the 4 vertices of one camera-facing fishing bobber billboard quad.
pub fn bobber_quad_vertices(
    p: glam::DVec3,
    camera: glam::DVec3,
    right: glam::DVec3,
    up: glam::DVec3,
    r: Rect,
    light: u8,
    out: &mut Vec<Vertex>,
) {
    let s = 0.25;
    let uv = [[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]];
    let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
    let corners = [
        p - right * s - up * s,
        p + right * s - up * s,
        p + right * s + up * s,
        p - right * s + up * s,
    ];
    for (v, uv) in corners.iter().zip(uv) {
        out.push(Vertex {
            normal: [0; 4],
            pos: (*v - camera).as_vec3().to_array(),
            uv,
            layer: 0,
            color: 0xFFFF_FFFF,
            light: packed,
            glint_uv: [0.0, 0.0],
        });
    }
}

/// Third-person hand anchor for another player's fishing rod.
pub fn remote_hook_hand(owner: &Mob, alpha: f64) -> glam::DVec3 {
    let lerp = |a: Vec3, b: Vec3| {
        glam::DVec3::new(
            a.x + (b.x - a.x) * alpha,
            a.y + (b.y - a.y) * alpha,
            a.z + (b.z - a.z) * alpha,
        )
    };
    let feet = lerp(owner.previous, owner.position);
    let body = mod_api::client::camera::lerp(alpha as f32, owner.previous_body_yaw, owner.body_yaw);
    let offset = rod_hand_offset(
        1.0,
        body,
        owner.pose() == mod_api::Pose::Crouching,
        owner.model_scale(),
    );
    let eye = owner.eye_y() - owner.position.y;
    feet + glam::DVec3::new(offset.x, eye + offset.y, offset.z)
}
