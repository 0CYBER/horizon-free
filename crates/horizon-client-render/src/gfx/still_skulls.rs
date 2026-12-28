//! Draws the still skulls and heads (`block_entity_render/still_skulls.rs`): one instance buffer
//! a section, uploaded when the section changes, and their meshes in a texture the vertex shader
//! reads (OpenGL 3.3 has no storage buffers).

use super::{EntityPipelineOptions, entity_pipeline_factory, frame_targets, static_entity_shader};
use crate::block_entity_render::{SkullCorner, SkullInstance, SkullRun, StillSkullFrame};
use std::collections::HashMap;

/// A sky or post effect (including a reader of the motion guide) does
/// not change the entity pipeline. Keep packs that draw or trace the
/// models, or render another view of them, on the entity stream.
pub(super) fn ordinary_entities(pack: super::external::Capabilities) -> bool {
    !pack.entities && !pack.entity_shadow && !pack.ray_entities && !pack.reflection
}

/// The mesh texture's width: three texels a corner.
const WIDTH: u32 = 768;
const CORNERS_A_ROW: usize = WIDTH as usize / 3;

struct Section {
    buffer: wgpu::Buffer,
    revision: u64,
    runs: std::sync::Arc<[SkullRun]>,
}

pub(super) struct SkullDraws {
    pipeline: wgpu::RenderPipeline,
    /// The same through `fs_entity_clipped`, for a world view with a clip plane.
    clipped: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    meshes: Option<(wgpu::Texture, wgpu::BindGroup)>,
    corners_revision: u64,
    sections: HashMap<[i32; 3], Section>,
    /// The sections of this frame, in the view.
    visible: Vec<[i32; 3]>,
}

impl SkullDraws {
    pub(super) fn new(
        device: &wgpu::Device,
        reuse: &super::reuse::Reuse,
        entities: &wgpu::BindGroupLayout,
        camera: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        linear: bool,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Still skull meshes"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Still skulls"),
            source: wgpu::ShaderSource::Wgsl(
                (static_entity_shader() + include_str!("../still_skull.wgsl")).into(),
            ),
        });
        let pipelines = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Still skulls"),
            bind_group_layouts: &[Some(entities), Some(camera), Some(&layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Sint32x3, 1 => Uint32, 2 => Uint32];
        let buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<SkullInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &attributes,
        })];
        let kept = reuse.on(device);
        let factory = entity_pipeline_factory(
            &kept, &pipelines, &pipelines, &shader, &buffers, format, linear,
        );
        // gfx.rs's `entity_pipeline`, which drew the same heads, and the world views' clipped one.
        let make = |label, constant, fragment| {
            factory(EntityPipelineOptions {
                label,
                cull_mode: None,
                depth_write: true,
                compare: wgpu::CompareFunction::GreaterEqual,
                bias: wgpu::DepthBiasState {
                    constant,
                    slope_scale: 0.0,
                    clamp: 0.0,
                },
                blend: wgpu::BlendState::ALPHA_BLENDING,
                clouds: false,
                vertex: "vs_still_skull",
                fragment,
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        Self {
            pipeline: make("Still skulls", 128, "fs_entity"),
            clipped: make("Still skulls (clipped world view)", 0, "fs_entity_clipped"),
            layout,
            meshes: None,
            corners_revision: 0,
            sections: HashMap::new(),
            visible: Vec::new(),
        }
    }

    /// Uploads what changed. False where there was no video memory for it.
    #[must_use]
    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &super::submit::Queue,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        frame: &StillSkullFrame,
    ) -> bool {
        if frame.corners.is_empty() {
            // Nothing kept: no heads near, or a frame that draws them all itself.
            self.meshes = None;
            self.corners_revision = 0;
            self.sections.clear();
        } else if self.corners_revision != frame.corners_revision {
            let Some(meshes) = self.mesh_texture(device, queue, &frame.corners) else {
                return false;
            };
            self.meshes = Some(meshes);
            self.corners_revision = frame.corners_revision;
        }
        self.visible.clear();
        for section in &frame.sections {
            let bytes: &[u8] = bytemuck::cast_slice(&section.instances);
            let kept = self.sections.get(&section.section);
            if kept.is_none_or(|kept| kept.revision != section.revision) {
                let room = kept
                    .map(|kept| kept.buffer.size())
                    .filter(|&size| size >= bytes.len() as u64);
                let buffer = match room {
                    Some(_) => self.sections.remove(&section.section).map(|s| s.buffer),
                    None => frame_targets::made(device, frame_targets::Kind::Buffers, || {
                        device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("Still skull instances"),
                            size: bytes.len() as u64,
                            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        })
                    }),
                };
                let Some(buffer) = buffer else {
                    return false;
                };
                uploads.buffer(encoder, &buffer, 0, bytes);
                self.sections.insert(
                    section.section,
                    Section {
                        buffer,
                        revision: section.revision,
                        runs: section.runs.clone(),
                    },
                );
            }
            self.visible.push(section.section);
        }
        true
    }

    /// Uploads the meshes and instances again: their copies never reached the GPU.
    pub(super) fn forget_uploads(&mut self) {
        self.meshes = None;
        self.corners_revision = 0;
        self.sections.clear();
        self.visible.clear();
    }

    /// Drops the sections the frame's list no longer holds, once it has grown past it.
    pub(super) fn trim(&mut self) {
        // Sections out of view keep their buffers for when the camera turns back to them.
        if self.sections.len() > self.visible.len() * 4 + 64 {
            let visible: std::collections::HashSet<_> = self.visible.iter().copied().collect();
            self.sections.retain(|key, _| visible.contains(key));
        }
    }

    fn mesh_texture(
        &self,
        device: &wgpu::Device,
        queue: &super::submit::Queue,
        corners: &[SkullCorner],
    ) -> Option<(wgpu::Texture, wgpu::BindGroup)> {
        let rows = corners.len().div_ceil(CORNERS_A_ROW).next_power_of_two() as u32;
        let size = wgpu::Extent3d {
            width: WIDTH,
            height: rows,
            depth_or_array_layers: 1,
        };
        let made = frame_targets::made(device, frame_targets::Kind::Buffers, || {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Still skull meshes"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba32Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = texture.create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Still skull meshes"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            (texture, group)
        })?;
        let mut texels = corners.to_vec();
        texels.resize(rows as usize * CORNERS_A_ROW, SkullCorner::default());
        queue.write_texture(
            made.0.as_image_copy(),
            bytemuck::cast_slice(&texels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WIDTH * 16),
                rows_per_image: None,
            },
            size,
        );
        Some(made)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.visible.is_empty()
    }

    /// Draws the frame's heads. `indices` are the quad indices; `entities` and `camera` are
    /// bound as for the static block entities.
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        entities: &wgpu::BindGroup,
        camera: &wgpu::BindGroup,
        indices: &wgpu::Buffer,
        clipped: bool,
    ) {
        let Some((_, meshes)) = &self.meshes else {
            return;
        };
        if self.visible.is_empty() {
            return;
        }
        pass.set_pipeline(if clipped {
            &self.clipped
        } else {
            &self.pipeline
        });
        pass.set_bind_group(0, entities, &[]);
        pass.set_bind_group(1, camera, &[]);
        pass.set_bind_group(2, meshes, &[]);
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        for section in self.visible.iter().filter_map(|key| self.sections.get(key)) {
            for run in section.runs.iter() {
                // Bound at the run's first: OpenGL has no base instance.
                let offset = u64::from(run.first) * std::mem::size_of::<SkullInstance>() as u64;
                pass.set_vertex_buffer(0, section.buffer.slice(offset..));
                pass.draw_indexed(0..run.vertices / 4 * 6, 0, 0..run.count);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::external::Capabilities, ordinary_entities};

    #[test]
    fn post_effects_can_use_the_depth_of_still_heads_but_entity_stages_need_the_stream() {
        let post = Capabilities {
            replaces_sky: true,
            motion: true,
            jitter: true,
            ..Default::default()
        };
        assert!(ordinary_entities(post));
        for pack in [
            Capabilities {
                entities: true,
                ..post
            },
            Capabilities {
                shadow: true,
                entity_shadow: true,
                ..post
            },
            Capabilities {
                ray_scene: true,
                ray_entities: true,
                ..post
            },
            Capabilities {
                reflection: true,
                ..post
            },
        ] {
            assert!(!ordinary_entities(pack));
        }
    }
}
