//! The clouds a frame draws: their mesh, uniform and the sectors in view.

use super::*;

#[cfg(test)]
mod tests;

/// What `Renderer::prepare_clouds` leaves for the frame's draws.
#[derive(Default)]
pub(super) struct PreparedClouds {
    pub(super) indirect: Option<crate::clouds::gpu::Draw>,
    pub(super) quads: u32,
    pub(super) alpha: f32,
    /// The sector-ordered quads of the sectors in view: the first `range_count`.
    pub(super) ranges: [std::ops::Range<u32>; 16],
    pub(super) range_count: usize,
}

impl Renderer {
    /// Meshes and uploads vanilla's clouds and culls their sectors against `view`; no quads where a
    /// mod draws its own (`mod_clouds`) or a pack hides them. `None` without the room for the mesh.
    pub(super) fn prepare_clouds(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        view: &Frustum,
        mod_clouds: bool,
        pack_draws_clouds: bool,
        oit: bool,
    ) -> Option<PreparedClouds> {
        let native_clouds = self.executor.is_none_or(|c| !c.hides_clouds) && !mod_clouds;
        let (cloud_quads, cloud_offset, cloud_alpha) =
            if let Some(input) = frame.clouds.as_ref().filter(|_| native_clouds) {
                let prepared = crate::spans::time("clouds", || {
                    if !oit
                        && !pack_draws_clouds
                        && let Some((uniform, draw)) = self.cloud_rebuild.gpu.prepare(
                            &self.device,
                            encoder,
                            &mut self.uploads,
                            self.own_timing.as_mut(),
                            input,
                        )
                    {
                        return Some((0, uniform, Some(draw)));
                    }
                    let target = crate::clouds::Target {
                        mesh: &mut self.cloud_mesh,
                        instances: &mut self.cloud_instances,
                        vertices: &mut self.cloud_vertices,
                    };
                    self.cloud_rebuild
                        .prepare(target, &self.device, &self.queue, input, pack_draws_clouds)
                        .map(|(quads, uniform)| (quads, uniform, None))
                });
                let Some((quads, mut uniform, indirect)) = prepared else {
                    // The mesh is built again once there is room.
                    self.cloud_rebuild.forget();
                    return None;
                };
                if self
                    .cloud_rebuild
                    .near
                    .prepare(
                        &self.device,
                        encoder,
                        &mut self.uploads,
                        input,
                        &mut uniform,
                        !oit && !pack_draws_clouds,
                    )
                    .is_none()
                {
                    self.cloud_rebuild.forget();
                    return None;
                }
                self.uploads.buffer(
                    encoder,
                    &self.cloud_uniform,
                    0,
                    bytemuck::bytes_of(&uniform),
                );
                if let Some(draw) = indirect {
                    // Classic blending draws the entire disc in ring order. Only reject
                    // a wholly invisible slab, with the same padding as the CPU tiles.
                    let origin = Vec3::from_array(uniform.offset());
                    let radius = draw.radius;
                    let top = if input.fast { 0.0 } else { 4.0 };
                    let pad = Vec3::splat(0.5);
                    let min = origin + Vec3::new(-radius, 0.0, -radius) - pad;
                    let max = origin + Vec3::new(radius + 12.0, top, radius + 12.0) + pad;
                    return Some(PreparedClouds {
                        indirect: view.intersects(min, max).then_some(draw),
                        ..Default::default()
                    });
                }
                (quads, uniform.offset(), uniform.alpha())
            } else {
                (0, [0.0; 3], 0.0)
            };
        // Cull the 16 angular cloud sectors against the camera frustum on the
        // stack (zero heap allocation, coalescing into 1–2 draw calls per pass).
        let mut cloud_range_buf: [std::ops::Range<u32>; 16] = std::array::from_fn(|_| 0..0);
        let mut cloud_range_count = 0usize;
        if cloud_quads > 0 {
            let top_y = self.cloud_rebuild.tile_top();
            let [ox, oy, oz] = cloud_offset;
            let tiles = self.cloud_rebuild.tiles();
            let n = tiles.len();
            if (4..=16).contains(&n) {
                let mut min_x = [0.0f32; 16];
                let mut min_y = [0.0f32; 16];
                let mut min_z = [0.0f32; 16];
                let mut max_x = [0.0f32; 16];
                let mut max_y = [0.0f32; 16];
                let mut max_z = [0.0f32; 16];
                let lo_y = oy - 0.5;
                let hi_y = oy + top_y + 0.5;
                for (i, tile) in tiles.iter().enumerate() {
                    min_x[i] = ox + tile.min_x - 0.5;
                    min_y[i] = lo_y;
                    min_z[i] = oz + tile.min_z - 0.5;
                    max_x[i] = ox + tile.max_x + 0.5;
                    max_y[i] = hi_y;
                    max_z[i] = oz + tile.max_z + 0.5;
                }
                let batch = AabbBatch {
                    min_x: &min_x[..n],
                    min_y: &min_y[..n],
                    min_z: &min_z[..n],
                    max_x: &max_x[..n],
                    max_y: &max_y[..n],
                    max_z: &max_z[..n],
                };
                let mut mask = [0u64; 1];
                view.intersects_batch_soa_masks(&batch, &mut mask);
                let mut m = mask[0];
                while m != 0 {
                    let i = m.trailing_zeros() as usize;
                    m &= m - 1;
                    let tile = &tiles[i];
                    let start = tile.first_quad;
                    let end = start + tile.quad_count;
                    if cloud_range_count > 0 && cloud_range_buf[cloud_range_count - 1].end == start
                    {
                        cloud_range_buf[cloud_range_count - 1].end = end;
                    } else if cloud_range_count < cloud_range_buf.len() {
                        cloud_range_buf[cloud_range_count] = start..end;
                        cloud_range_count += 1;
                    }
                }
            } else {
                let pad = Vec3::splat(0.5);
                for tile in tiles {
                    let min = Vec3::new(ox + tile.min_x, oy, oz + tile.min_z) - pad;
                    let max = Vec3::new(ox + tile.max_x, oy + top_y, oz + tile.max_z) + pad;
                    if view.intersects(min, max) {
                        let start = tile.first_quad;
                        let end = start + tile.quad_count;
                        if cloud_range_count > 0
                            && cloud_range_buf[cloud_range_count - 1].end == start
                        {
                            cloud_range_buf[cloud_range_count - 1].end = end;
                        } else if cloud_range_count < cloud_range_buf.len() {
                            cloud_range_buf[cloud_range_count] = start..end;
                            cloud_range_count += 1;
                        }
                    }
                }
            }
        }
        Some(PreparedClouds {
            indirect: None,
            quads: cloud_quads,
            alpha: cloud_alpha,
            ranges: cloud_range_buf,
            range_count: cloud_range_count,
        })
    }
}
