//! A waving flag is six faces like a moving block. Its layers have one pose
//! and different sprite rectangles and colours, in the order they are drawn.

use super::{BlockInstances, Instance, MESHES, PreparedModelDraw, VERTICES};
use crate::hud::Rect;
use glam::{Mat4, Vec3};

/// The flag meshes and poses allocated during one traversal of the block entities.
pub struct BannerDraws<'a> {
    blocks: &'a mut BlockInstances,
    draws: &'a mut Vec<PreparedModelDraw>,
    reserve: Option<&'a dyn Fn(&mut BlockInstances) -> bool>,
    meshes: [Option<u32>; 2],
    poses: std::ops::Range<usize>,
}

impl<'a> BannerDraws<'a> {
    pub fn new(
        blocks: &'a mut BlockInstances,
        draws: &'a mut Vec<PreparedModelDraw>,
        reserve: &'a dyn Fn(&mut BlockInstances) -> bool,
    ) -> Self {
        Self {
            blocks,
            draws,
            reserve: Some(reserve),
            meshes: [None; 2],
            poses: 0..0,
        }
    }

    /// The same standing and wall flag parts throughout this traversal. Other
    /// shapes and any flags that won't fit take the ordinary vertex path.
    pub(crate) fn pose(&mut self, wall: bool, faces: &[[[f32; 5]; 4]], pose: Mat4) -> Option<u32> {
        self.reserve?;
        let data = &mut self.blocks.meshes;
        let slot = &mut self.meshes[usize::from(wall)];
        let mesh = if let Some(mesh) = *slot {
            mesh
        } else {
            let start = data.len();
            if faces.len() != VERTICES / 4 || start + VERTICES > MESHES * VERTICES {
                return None;
            }
            for face in faces {
                let p = face.map(|[x, y, z, _, _]| Vec3::new(x, y, z) * (1.0 / 16.0));
                let normal = (p[1] - p[0]).cross(p[2] - p[0]);
                if normal == Vec3::ZERO {
                    data.truncate(start);
                    return None;
                }
                let [nx, ny, nz] = normal.to_array();
                for (point, [_, _, _, u, v]) in p.into_iter().zip(*face) {
                    let [x, y, z] = point.to_array();
                    data.push([x, y, z, u, v, nx, ny, nz].map(f32::to_bits));
                }
            }
            *slot = Some(start as u32);
            start as u32
        };
        // A matrix takes two corners. Reserve a whole slot so the next
        // ordinary model still starts at a multiple of VERTICES.
        if self.poses.is_empty() {
            let end = data.len() + VERTICES;
            if end > MESHES * VERTICES {
                return None;
            }
            self.poses = data.len()..end;
            data.resize(end, [0; 8]);
        }
        let at = self.poses.start;
        self.poses.start += 2;
        let columns: [[u32; 8]; 2] = bytemuck::cast(pose.to_cols_array());
        data[at..at + 2].copy_from_slice(&columns);
        // `vs_block_instance`: flag bit, pose offset and model offset in corners.
        Some(0x4000_0000 | (at as u32) << 16 | mesh)
    }

    pub(crate) fn layer(&mut self, cpu: usize, pose: u32, r: Rect, color: u32, light: u32) -> bool {
        if !self.reserve.is_some_and(|reserve| reserve(self.blocks)) {
            self.reserve = None;
            return false;
        }
        self.blocks.append(
            self.draws,
            cpu as u32,
            Instance {
                origin: [r.u0, r.v0, r.u1 - r.u0],
                mesh: pose,
                data: [(r.v1 - r.v0).to_bits(), color, light],
            },
            (VERTICES / 4) as u32,
        );
        true
    }
}
