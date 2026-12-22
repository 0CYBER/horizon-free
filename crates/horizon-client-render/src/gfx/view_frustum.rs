//! The camera's view frustum, as camera-relative clip planes.

use super::world_warp::WorldWarp;
use glam::{BVec4A, Mat4, Vec3, Vec4};

#[path = "view_frustum_batch.rs"]
mod batch;
pub use batch::AabbBatch;

/// The lane values one four-plane evaluation needs. A frustum is built once per frame and
/// asked thousands of times, so the transpose and the corner masks are stored here instead of
/// being rebuilt on every query.
#[derive(Clone, Copy, Debug)]
struct Lanes {
    nx: Vec4,
    ny: Vec4,
    nz: Vec4,
    w: Vec4,
    mx: BVec4A,
    my: BVec4A,
    mz: BVec4A,
}

impl Lanes {
    fn of(planes: [Vec4; 4]) -> Self {
        let t = Mat4::from_cols(planes[0], planes[1], planes[2], planes[3]).transpose();
        let (nx, ny, nz, w) = (t.x_axis, t.y_axis, t.z_axis, t.w_axis);
        Self {
            nx,
            ny,
            nz,
            w,
            mx: nx.cmpge(Vec4::ZERO),
            my: ny.cmpge(Vec4::ZERO),
            mz: nz.cmpge(Vec4::ZERO),
        }
    }

    /// Evaluates the four planes against the box corners chosen by each plane normal's sign
    /// (`positive_for_ge == true` picks `max` for `n >= 0`, `false` picks `min` for `n >= 0`).
    /// Matches `p.truncate().dot(v) + p.w` bit-for-bit.
    #[inline(always)]
    fn eval_box(&self, min: Vec3, max: Vec3, positive_for_ge: bool) -> Vec4 {
        let (hi_x, lo_x) = if positive_for_ge {
            (Vec4::splat(max.x), Vec4::splat(min.x))
        } else {
            (Vec4::splat(min.x), Vec4::splat(max.x))
        };
        let (hi_y, lo_y) = if positive_for_ge {
            (Vec4::splat(max.y), Vec4::splat(min.y))
        } else {
            (Vec4::splat(min.y), Vec4::splat(max.y))
        };
        let (hi_z, lo_z) = if positive_for_ge {
            (Vec4::splat(max.z), Vec4::splat(min.z))
        } else {
            (Vec4::splat(min.z), Vec4::splat(max.z))
        };
        let vx = Vec4::select(self.mx, hi_x, lo_x);
        let vy = Vec4::select(self.my, hi_y, lo_y);
        let vz = Vec4::select(self.mz, hi_z, lo_z);
        (((self.nx * vx) + (self.ny * vy)) + (self.nz * vz)) + self.w
    }

    /// Evaluates the four planes at `point`.
    #[inline(always)]
    fn eval_point(&self, point: Vec3) -> Vec4 {
        (((self.nx * Vec4::splat(point.x)) + (self.ny * Vec4::splat(point.y)))
            + (self.nz * Vec4::splat(point.z)))
            + self.w
    }
}

/// Camera-relative clip planes (`Frustum`).
#[derive(Clone, Copy, Debug)]
pub struct Frustum {
    planes: [Vec4; 6],
    /// Lanes of `planes[0..4]`.
    sides: Lanes,
    /// Lanes of `planes[4]` and `planes[5]`, each twice, so the depth pair stays four lanes.
    depth: Lanes,
    /// The world warp the world is drawn with (`world_warp`): each test bends its box or point
    /// first, so what is culled matches what the shaders draw.
    pub(super) warp: Option<WorldWarp>,
}
impl Frustum {
    /// A frustum from `planes`, without a warp. Every stored lane value comes from here, so no
    /// query can hold a result built from planes that are no longer the ones stored.
    pub(super) fn new(planes: [Vec4; 6]) -> Self {
        Self {
            sides: Lanes::of([planes[0], planes[1], planes[2], planes[3]]),
            depth: Lanes::of([planes[4], planes[5], planes[4], planes[5]]),
            planes,
            warp: None,
        }
    }
    /// The same planes, testing what `warp` bends.
    pub fn warped(self, warp: Option<WorldWarp>) -> Self {
        Self {
            warp: warp.filter(WorldWarp::is_valid),
            ..self
        }
    }
    fn bent(&self, min: Vec3, max: Vec3) -> (Vec3, Vec3) {
        match &self.warp {
            Some(w) => w.envelope(min, max),
            None => (min, max),
        }
    }
    /// The camera-relative box `min..max` as six planes, each facing in.
    pub fn boxed(min: Vec3, max: Vec3) -> Self {
        let axis = |i: usize| Vec3::AXES[i].extend(0.0);
        let planes = std::array::from_fn(|i| match i % 2 {
            0 => axis(i / 2) + Vec4::W * -min[i / 2],
            _ => -axis(i / 2) + Vec4::W * max[i / 2],
        });
        Self::new(planes)
    }
    /// Whether the camera-relative box `min..max` is at least partly inside.
    #[inline]
    pub fn intersects(&self, min: Vec3, max: Vec3) -> bool {
        let (min, max) = self.bent(min, max);
        // For boxes, one plane at a time is faster than four lanes, also when all six planes
        // are asked, so this query walks the planes itself instead of using the stored lanes.
        for p in self.planes {
            let x = if p.x >= 0.0 { max.x } else { min.x };
            let y = if p.y >= 0.0 { max.y } else { min.y };
            let z = if p.z >= 0.0 { max.z } else { min.z };
            if ((p.x * x + p.y * y) + p.z * z) + p.w < 0.0 {
                return false;
            }
        }
        true
    }
    /// Whether a camera-relative sphere is at least partly inside. Frustum
    /// planes are normalized, so each test needs only one dot product and a
    /// radius comparison.
    #[inline]
    pub fn intersects_sphere(&self, center: Vec3, radius: f32) -> bool {
        if !center.is_finite() || !radius.is_finite() || radius < 0.0 {
            return true;
        }
        if let Some(w) = &self.warp {
            let (min, max) = w.envelope(center - radius, center + radius);
            return self.warped(None).intersects(min, max);
        }
        let limit = Vec4::splat(-radius);
        if self.sides.eval_point(center).cmplt(limit).any() {
            return false;
        }
        !self.depth.eval_point(center).cmplt(limit).any()
    }
    /// Depth clip planes alone: X/Y projection jitter cannot change this test.
    /// Retaining side-of-screen geometry makes this safe before TAA selects a phase.
    #[inline]
    pub fn intersects_depth(&self, min: Vec3, max: Vec3) -> bool {
        if !min.is_finite() || !max.is_finite() || !min.cmple(max).all() {
            return true;
        }
        let (min, max) = self.bent(min, max);
        !self.depth.eval_box(min, max, true).cmplt(Vec4::ZERO).any()
    }
    /// Whether the camera-relative box `min..max` is entirely inside. Then
    /// `intersects` accepts every box within it: each plane's distance only
    /// grows from this box's nearest corner to the inner box's farthest, and
    /// rounding keeps that order.
    #[inline]
    pub fn contains(&self, min: Vec3, max: Vec3) -> bool {
        let (min, max) = self.bent(min, max);
        if !self.sides.eval_box(min, max, false).cmpge(Vec4::ZERO).all() {
            return false;
        }
        self.depth.eval_box(min, max, false).cmpge(Vec4::ZERO).all()
    }
    /// Whether the camera-relative `point` is on or inside every plane (vanilla's
    /// `Frustum.pointInFrustum`). A point that is not finite is kept: a test that cannot
    /// tell must not hide the particle. The particles' test drops one first, as vanilla's
    /// comparisons do (`particles::view_cull::in_view`).
    #[inline]
    pub fn contains_point(&self, point: Vec3) -> bool {
        if !point.is_finite() {
            return true;
        }
        let point = self.warp.map_or(point, |w| w.point(point));
        if !self.sides.eval_point(point).cmpge(Vec4::ZERO).all() {
            return false;
        }
        self.depth.eval_point(point).cmpge(Vec4::ZERO).all()
    }
    /// The same frustum seen from a camera moved `blocks` back along the view direction
    /// (vanilla's `Frustum.offset`): the sides open up near the camera and the near plane
    /// moves behind it, so what sits just behind or beside the camera stays inside.
    ///
    /// The view direction is the normal of the depth planes (the two are opposite), signed
    /// towards where the side planes point. A frustum that has no direction to pull along
    /// comes back unchanged: a box with no depth planes (the shadow pass's), and a box whose
    /// sides are parallel to the view direction (an orthographic projection), where the side
    /// normals cancel and say nothing about which way is forward.
    pub fn pulled_back(&self, blocks: f32) -> Frustum {
        let sides: Vec3 = self.planes[..4].iter().map(|p| p.truncate()).sum();
        let depth = self.planes[4].truncate();
        let along = depth.dot(sides);
        // A perspective frustum's four side normals each lean forward, so this is well above 1.
        if along.abs() < 1.0e-3 {
            return *self;
        }
        let toward_sides = if along > 0.0 { depth } else { -depth };
        let axis = toward_sides.normalize_or_zero();
        let mut planes = self.planes;
        for plane in &mut planes {
            plane.w += blocks * plane.truncate().dot(axis);
        }
        // The planes changed, so the stored lanes are rebuilt instead of copied from `self`.
        let mut pulled = Self::new(planes);
        pulled.warp = self.warp;
        pulled
    }
    /// The frustum of a camera-relative `view_proj`, for tests outside this module and the
    /// `entity_cull_bench` example.
    #[doc(hidden)]
    pub fn from_view_projection(view_proj: glam::Mat4) -> Frustum {
        Self::new(super::frustum(view_proj))
    }
    /// The planes, unchanged.
    pub(super) fn planes(&self) -> [Vec4; 6] {
        self.planes
    }
}
#[cfg(test)]
mod tests {
    use super::{Frustum, Vec3};
    use crate::gfx::world_projection;
    use glam::Mat4;

    const FOV: f32 = 70.0;
    const ASPECT: f32 = 16.0 / 9.0;
    const FAR: f32 = 512.0;
    const EPS: f32 = 0.01;

    fn looking_down_minus_z() -> Frustum {
        Frustum::from_view_projection(world_projection(FOV, ASPECT, FAR))
    }

    fn tangents() -> (f32, f32) {
        let up = (FOV / 2.0).to_radians().tan();
        (up * ASPECT, up)
    }

    /// Each of the six planes of the unmoved frustum, a point just inside and one just outside,
    /// from the field of view worked out by hand.
    #[test]
    fn a_point_is_inside_only_within_all_six_planes() {
        let view = looking_down_minus_z();
        let (tan_x, tan_y) = tangents();
        let depth = 10.0;
        let inside = [
            Vec3::new(0.0, 0.0, -depth),
            Vec3::new(depth * tan_x - EPS, 0.0, -depth),
            Vec3::new(-(depth * tan_x - EPS), 0.0, -depth),
            Vec3::new(0.0, depth * tan_y - EPS, -depth),
            Vec3::new(0.0, -(depth * tan_y - EPS), -depth),
            Vec3::new(0.0, 0.0, -0.06),
            Vec3::new(0.0, 0.0, -(FAR - 0.1)),
        ];
        let outside = [
            Vec3::new(depth * tan_x + EPS, 0.0, -depth),
            Vec3::new(-(depth * tan_x + EPS), 0.0, -depth),
            Vec3::new(0.0, depth * tan_y + EPS, -depth),
            Vec3::new(0.0, -(depth * tan_y + EPS), -depth),
            Vec3::new(0.0, 0.0, -0.04),
            Vec3::new(0.0, 0.0, -(FAR + 0.1)),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(0.0, 0.0, 0.0),
        ];
        for p in inside {
            assert!(view.contains_point(p), "{p} should be inside");
        }
        for p in outside {
            assert!(!view.contains_point(p), "{p} should be outside");
        }
        assert!(view.contains_point(Vec3::NAN), "an unknown point is kept");
    }

    /// Camera 3 blocks back: its apex is at z = 3, so the sides open by 3 * tan, the near
    /// plane is at z = 3 - 0.05 and the far plane at z = 3 - FAR.
    #[test]
    fn pulling_the_camera_back_moves_every_plane() {
        let (tan_x, tan_y) = tangents();
        let back = looking_down_minus_z().pulled_back(3.0);
        let inside = [
            Vec3::new(0.0, 0.0, 2.9),
            Vec3::new(3.0 * tan_x - EPS, 0.0, 0.0),
            Vec3::new(-(3.0 * tan_x - EPS), 0.0, 0.0),
            Vec3::new(0.0, 3.0 * tan_y - EPS, 0.0),
            Vec3::new(0.0, -(3.0 * tan_y - EPS), 0.0),
            Vec3::new(0.0, 0.0, 3.0 - FAR + 0.1),
        ];
        let outside = [
            Vec3::new(0.0, 0.0, 3.0),
            Vec3::new(3.0 * tan_x + EPS, 0.0, 0.0),
            Vec3::new(-(3.0 * tan_x + EPS), 0.0, 0.0),
            Vec3::new(0.0, 3.0 * tan_y + EPS, 0.0),
            Vec3::new(0.0, -(3.0 * tan_y + EPS), 0.0),
            Vec3::new(0.0, 0.0, 3.0 - FAR - 0.1),
        ];
        for p in inside {
            assert!(back.contains_point(p), "{p} should be inside");
        }
        for p in outside {
            assert!(!back.contains_point(p), "{p} should be outside");
        }
        // The unmoved frustum does not have the point that only the offset one has.
        assert!(!looking_down_minus_z().contains_point(Vec3::new(0.0, 0.0, 2.9)));
        // An offset of nothing changes no verdict.
        let same = looking_down_minus_z();
        let unmoved = same.pulled_back(0.0);
        for p in [
            Vec3::new(1.0, 2.0, -3.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(40.0, 0.0, -5.0),
        ] {
            assert_eq!(same.contains_point(p), unmoved.contains_point(p));
        }
    }

    /// The offset follows the camera's own view direction, whatever way it looks.
    #[test]
    fn the_offset_is_along_the_view_direction() {
        for (yaw, pitch) in [(0.3_f32, 0.0_f32), (2.0, -0.5), (-1.2, 0.9), (3.0, 1.2)] {
            let pose = Mat4::from_rotation_x(pitch) * Mat4::from_rotation_y(yaw);
            let view = Frustum::from_view_projection(world_projection(FOV, ASPECT, FAR) * pose);
            let forward = pose.inverse().transform_vector3(-Vec3::Z);
            let back = view.pulled_back(3.0);
            assert!(
                back.contains_point(forward * -2.9),
                "{yaw} {pitch}: 2.9 behind"
            );
            assert!(
                !back.contains_point(forward * -3.0),
                "{yaw} {pitch}: 3 behind"
            );
            assert!(
                !view.contains_point(forward * -2.9),
                "{yaw} {pitch}: unmoved"
            );
            assert!(back.contains_point(forward * 20.0) && view.contains_point(forward * 20.0));
        }
    }

    /// An orthographic box has no apex to pull back from: its side normals cancel, so there is
    /// no direction, and the frustum must come back as it was.
    #[test]
    fn an_orthographic_frustum_stays_where_it_is() {
        let ortho =
            Frustum::from_view_projection(Mat4::orthographic_rh(-8.0, 8.0, -4.5, 4.5, 100.0, 0.05));
        let moved = ortho.pulled_back(3.0);
        for p in [
            Vec3::new(0.0, 0.0, 2.0),
            Vec3::new(0.0, 0.0, -9.0),
            Vec3::new(7.9, 4.4, -9.0),
            Vec3::new(8.1, 0.0, -9.0),
            Vec3::new(0.0, 0.0, -101.0),
        ] {
            assert_eq!(ortho.contains_point(p), moved.contains_point(p), "{p}");
        }
    }

    /// The shadow pass's box has no depth planes, so no direction: it must not move.
    #[test]
    fn a_frustum_without_depth_planes_stays_where_it_is() {
        let perspective = looking_down_minus_z();
        let mut planes = perspective.planes();
        planes[4] = glam::Vec4::W;
        planes[5] = glam::Vec4::W;
        let flat = Frustum::new(planes);
        let past_far = Vec3::new(0.0, 0.0, -1.0e6);
        assert!(!perspective.contains_point(past_far));
        assert!(flat.contains_point(past_far));
        let moved = flat.pulled_back(3.0);
        for p in [
            Vec3::new(0.0, 0.0, 2.0),
            Vec3::new(0.0, 0.0, -9.0),
            Vec3::new(80.0, 0.0, -9.0),
            past_far,
        ] {
            assert_eq!(flat.contains_point(p), moved.contains_point(p));
        }
    }
}
