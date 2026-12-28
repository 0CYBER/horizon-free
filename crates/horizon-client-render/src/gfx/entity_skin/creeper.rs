//! A creeper has six rigid parts directly below the root. Two pairs of
//! legs share rotations. The shader composes their transforms once per
//! draw, from one root transform and the three local rotations.

use super::SkinPart;
use glam::{Mat3, Mat4, Quat, Vec3};

/// Two part slots immediately following the root. Model order can vary
/// with the resource file, so each pivot has its own rotation selector.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CreeperPose {
    pub pivots: [[f32; 3]; 6],
    /// Body, head, left hind/right front and right hind/left front.
    pub rotation: [u32; 6],
    /// Position and normal quaternions. JOML rounds the latter differently.
    pub head: [[f32; 4]; 2],
    /// Only x and w for each of the two leg quaternions.
    pub legs: [[f32; 4]; 2],
    pub padding: [u32; 2],
}

impl CreeperPose {
    /// CPU reference for the pose computed by the workgroup.
    pub(super) fn part(parts: &[SkinPart], index: usize) -> SkinPart {
        let root = parts[0];
        let pose: Self = bytemuck::cast([parts[1], parts[2]]);
        let [position, normal] = match pose.rotation[index] {
            0 => [[0., 0., 0., 1.]; 2],
            1 => pose.head,
            leg => {
                let [x, w, n, u] = pose.legs[leg as usize - 2];
                [[x, 0., 0., w], [n, 0., 0., u]]
            }
        };
        let base = root.transform() * Mat4::from_translation(Vec3::from_array(pose.pivots[index]));
        SkinPart::new(
            base * Mat4::from_quat(Quat::from_array(position)),
            Mat3::from_cols_array(&root.normal) * normal_rotation(normal),
        )
    }
}

/// The columns formed by JOML, retaining the normal quaternion's length.
#[inline]
pub fn normal_rotation([x, y, z, w]: [f32; 4]) -> Mat3 {
    let (ww, xx, yy, zz) = (w * w, x * x, y * y, z * z);
    let (xy, xz, xw, yz, yw, zw) = (x * y, x * z, x * w, y * z, y * w, z * w);
    Mat3::from_cols_array(&[
        ww + xx - zz - yy,
        (xy + xy) + (zw + zw),
        (xz + xz) - (yw + yw),
        (xy + xy) - (zw + zw),
        yy - zz + ww - xx,
        (yz + yz) + (xw + xw),
        (yw + yw) + (xz + xz),
        (yz + yz) - (xw + xw),
        zz - yy - xx + ww,
    ])
}
