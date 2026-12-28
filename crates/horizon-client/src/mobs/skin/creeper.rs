//! The unmodified six-part creeper. Other hierarchies, hidden parts,
//! non-uniform scales or independently animated legs use the full walk.
use super::{ModelNormals, Poses, Stored, StoredPart};
use crate::gfx::entity_skin::CreeperPose;
use glam::{EulerRot, Quat, Vec3};

pub(super) struct Rig {
    rest: CreeperPose,
    pub vertices: u32,
    pub bounds: (Vec3, Vec3),
}

impl Rig {
    pub fn new(parts: &[StoredPart], bounds: &[Option<(Vec3, Vec3)>]) -> Option<Box<Self>> {
        let [root, children @ ..] = parts else {
            return None;
        };
        if children.len() != 6
            || root.count != 0
            || root.pose != [0., 0., 0., 0., 0., 0., 1., 1., 1.]
        {
            return None;
        }
        let keys = [
            "body",
            "head",
            "left_hind_leg",
            "right_front_leg",
            "right_hind_leg",
            "left_front_leg",
        ]
        .map(super::super::anim::key);
        let mut rest = CreeperPose::default();
        let mut seen = 0;
        let mut vertices = 0;
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for (i, child) in children.iter().enumerate() {
            if child.end != i as u32 + 2 || child.pose[3..] != [0., 0., 0., 1., 1., 1.] {
                return None;
            }
            let k = keys.iter().position(|&key| key == child.key)?;
            seen |= 1 << k;
            rest.rotation[i] = [0, 1, 2, 2, 3, 3][k];
            let pivot = Vec3::from_slice(&child.pose) / 16.;
            rest.pivots[i] = pivot.to_array();
            vertices += child.count;
            // Enclose the whole sweep of each rotating part. Only render
            // culling uses this box. Gameplay and hit tests use the mob.
            let (center, half) = bounds[i + 1]?;
            let radius = (center.abs() + half).length();
            lo = lo.min(pivot - Vec3::splat(radius));
            hi = hi.max(pivot + Vec3::splat(radius));
        }
        (seen == 63).then(|| {
            Box::new(Self {
                rest,
                vertices,
                bounds: (lo, hi),
            })
        })
    }

    pub fn pose(
        &self,
        stored: &Stored,
        poses: &Poses,
        direct: bool,
        base: glam::Mat4,
    ) -> Option<(CreeperPose, glam::Mat3)> {
        let normals = ModelNormals::new(base);
        if !normals.trusted {
            return None;
        }
        let mut result = self.rest;
        let mut angles = [None; 4];
        for (i, part) in stored.parts.iter().enumerate() {
            let slot = part.slot as usize;
            let (p, hidden) = if direct {
                (
                    poses.value_at(slot),
                    poses.is_hidden_slot(slot, part.key) || poses.is_skipped_slot(slot, part.key),
                )
            } else {
                (
                    poses.pose_by_key(part.key, part.pose),
                    poses.is_hidden_key(part.key) || poses.is_skipped_key(part.key),
                )
            };
            if hidden || p[..3] != part.pose[..3] || p[5..] != part.pose[5..] {
                return None;
            }
            let kind = if i == 0 {
                0
            } else {
                self.rest.rotation[i - 1] as usize
            };
            if kind != 1 && p[4] != 0. || kind == 0 && p[3] != 0. {
                return None;
            }
            let angle = [p[3], p[4]];
            if angles[kind].replace(angle).is_some_and(|a| a != angle) {
                return None;
            }
        }
        // Keep the original angle evaluation and half-angle rounding.
        // The workgroup builds the six model and normal matrices.
        let [x, y] = angles[1]?;
        result.head = [
            Quat::from_euler(EulerRot::ZYX, 0., y, x).to_array(),
            ModelNormals::rotation_quaternion(x, y, 0.),
        ];
        for (i, leg) in result.legs.iter_mut().enumerate() {
            let [x, _] = angles[i + 2]?;
            let q = Quat::from_euler(EulerRot::ZYX, 0., 0., x);
            let n = ModelNormals::rotation_quaternion(x, 0., 0.);
            *leg = [q.x, q.w, n[0], n[3]];
        }
        Some((result, normals.matrix))
    }
}
