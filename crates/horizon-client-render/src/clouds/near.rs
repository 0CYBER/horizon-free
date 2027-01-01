//! The small camera-centred list drawn before the snapped mesh just outside fancy clouds.
use super::{Input, MaskSource, Quad, Uniform, cells, face_mask, faces, frame_targets};
use crate::gfx::upload::Uploads;

// Use enough whole Manhattan rings to cover the near cells whose order the four-cell
// snap can change. The rest of the large disc remains cached and drawn in its old order.
const RING: i32 = 8;
// One plane and four exterior walls per cell; six inward faces for at most nine cells.
const MAX_QUADS: usize = (1 + 2 * RING * (RING + 1)) as usize * 5 + 54;
// Bit 30 is a redundant sign bit of the packed X coordinate at every cloud distance.
// Flip it for this list; the Classic vertex shader restores it before decoding the cell.
const NEAR_BIT: u32 = 1 << 30;

#[derive(PartialEq, Eq)]
struct Key {
    mask: MaskSource,
    camera: [i64; 2],
    relative: [i32; 2],
    above: bool,
    radius: i32,
}

#[derive(Default)]
pub(crate) struct Near {
    key: Option<Key>,
    buffer: Option<wgpu::Buffer>,
    count: u32,
}

impl Near {
    pub fn forget(&mut self) {
        self.key = None;
        self.count = 0;
    }

    /// `CloudRenderer.buildMesh` and `buildExtrudedCell` for only the near rings.
    /// The full mesh still builds once per snap outside the layer. Only this small
    /// list follows the camera's cell at heights where the near plane can expose
    /// inward faces, and the shader skips the same cells in the large stream.
    /// OIT and shader packs continue to draw the original mesh.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut Uploads,
        input: &Input<'_>,
        uniform: &mut Uniform,
        classic: bool,
    ) -> Option<()> {
        let bottom = uniform.offset[1];
        let gap = bottom.max(-bottom - 4.0);
        if !classic || input.fast || gap <= 0.0 || gap > 0.5 {
            self.count = 0;
            self.key = None;
            return Some(());
        }
        let (mesh, current) = input.state();
        let relative = [uniform.offset[0], uniform.offset[2]].map(|o| (-o / 12.0).floor() as i32);
        let camera = [
            mesh.cell_x + (-current.offset[0] / 12.0).floor() as i64,
            mesh.cell_z + (-current.offset[2] / 12.0).floor() as i64,
        ];
        let radius = RING.min(mesh.radius);
        let key = Key {
            mask: MaskSource::from(input.texture),
            camera,
            relative,
            above: bottom < 0.0,
            radius,
        };
        uniform.offset[3] = radius as f32;
        if self.key.as_ref() == Some(&key) {
            return Some(());
        }

        let (w, h, occupied) = input.texture;
        let filled = |x: i32, z: i32| {
            let x = (camera[0] + i64::from(x)).rem_euclid(i64::from(*w)) as usize;
            let z = (camera[1] + i64::from(z)).rem_euclid(i64::from(*h)) as usize;
            occupied[z * *w as usize + x]
        };
        let mut packed = [0u32; MAX_QUADS];
        let mut count = 0;
        for (x, z) in cells(radius).take_while(|(x, z)| x.abs() + z.abs() <= radius) {
            if !filled(x, z) {
                continue;
            }
            let empty = [(0, -1), (0, 1), (-1, 0), (1, 0)].map(|(dx, dz)| !filled(x + dx, z + dz));
            for (direction, inward) in faces(face_mask(x, z, bottom, empty)) {
                let face = match direction {
                    _ if inward => 6 + direction,
                    0 => 1,
                    1 => 0,
                    side => side,
                };
                packed[count] = Quad {
                    x: (x + relative[0]) as i16,
                    z: (z + relative[1]) as i16,
                    face,
                }
                .packed()
                    ^ NEAR_BIT;
                count += 1;
            }
        }
        if count > 0 {
            if self.buffer.is_none() {
                self.buffer = Some(frame_targets::checked(
                    device,
                    frame_targets::Kind::Buffers,
                    || {
                        device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("Near cloud quads"),
                            size: (MAX_QUADS * std::mem::size_of::<u32>()) as u64,
                            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        })
                    },
                )?);
            }
            uploads.buffer(
                encoder,
                self.buffer.as_ref()?,
                0,
                bytemuck::cast_slice(&packed[..count]),
            );
        }
        self.key = Some(key);
        self.count = count as u32;
        Some(())
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.count > 0 {
            pass.set_vertex_buffer(
                0,
                self.buffer.as_ref().expect("near cloud buffer").slice(..),
            );
            pass.draw_indexed(0..6, 0, 0..self.count);
        }
    }
}
