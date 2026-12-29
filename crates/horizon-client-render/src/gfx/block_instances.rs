//! Moving blocks and beacon beams drawn as instances: each distinct model's vertices once, and 28
//! bytes a block,
//! instead of its vertices rebuilt and uploaded every frame. A run of blocks is staged among the
//! prepared draws, so it is drawn where its vertices would have been in the entity stream.

use super::{
    EntityPipelineOptions, PreparedModelDraw, PreparedModelInstance, entity_pipeline_factory,
    entity_shader, frame_targets,
};
use crate::{mesher::Vertex, render_slots};
use bytemuck::Zeroable;

mod banners;
pub use banners::BannerDraws;

/// [`PreparedModelDraw::generation`] of a run of blocks; its `slot` numbers the run.
const RUN: u64 = u64::MAX;
/// The models one frame can hold: a 49,152-byte uniform, more than the 16,384 bytes Vulkan
/// promises, so [`BlockInstances::usable`] asks the device.
const MESHES: usize = 64;
/// A full cube's: six faces.
const VERTICES: usize = 24;
/// The high bit selects the beam layout in `vs_block_instance`.
const BEAM: u32 = 1 << 31;
const MESH_BYTES: u64 = (MESHES * VERTICES * std::mem::size_of::<Corner>()) as u64;

/// A [`Vertex`] as the shader reads it: position, uv, colour, normal, and a spare word.
type Corner = [u32; 8];

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, Zeroable)]
struct Instance {
    /// For a flag, these seven words carry the sprite, pose and mesh,
    /// tint and light instead (see [`BannerDraws`]).
    origin: [f32; 3],
    mesh: u32,
    /// Six packed face lights, or a beam section's vertical span, scale and colour.
    data: [u32; 3],
}

struct Run {
    first: u32,
    count: u32,
    quads: u32,
}

/// The frame's blocks to draw as instances. The game fills it and the renderer takes it; both
/// keep their room from frame to frame.
#[derive(Default)]
pub struct BlockInstances {
    meshes: Vec<Corner>,
    /// Each model asked for this frame, by the caller's key; None when it can't be one.
    keys: crate::fast_hash::FxHashMap<u64, Option<u32>>,
    instances: Vec<Instance>,
    runs: Vec<Run>,
    /// All the world's beacons have the same sprite and animation time.
    beam: Option<u32>,
    /// A larger instance buffer, secured before replacing any vertices.
    replacement: Option<wgpu::Buffer>,
    /// Suppress retries for the rest of this frame if the pipelines failed.
    unavailable: bool,
}

impl BlockInstances {
    /// Whether a device of `limits` can bind the frame's models, and no mod reads the entity
    /// stream the blocks then stay out of (its spans, or `world_drawn`'s entities).
    pub fn usable(limits: &wgpu::Limits) -> bool {
        limits.max_uniform_buffer_binding_size >= MESH_BYTES
            && !render_slots::needs().entity_spans
            && !render_slots::world_drawn_hooked()
    }

    pub fn clear(&mut self) {
        self.meshes.clear();
        self.keys.clear();
        self.instances.clear();
        self.runs.clear();
        self.beam = None;
        self.replacement = None;
        self.unavailable = false;
    }

    /// The frame's mesh of the model `key` names, made by `model` the first time: its vertices at
    /// the origin, tinted. None when it is not six plain faces or the frame holds no more models.
    pub fn mesh(&mut self, key: u64, model: impl FnOnce() -> Option<Vec<Vertex>>) -> Option<u32> {
        let meshes = &mut self.meshes;
        *self.keys.entry(key).or_insert_with(|| {
            let index = meshes.len() / VERTICES;
            let vertices = model().filter(|v| {
                index < MESHES
                    && v.len() == VERTICES
                    && v.iter().all(|v| v.layer == 0 && v.glint_uv == [0.0; 2])
            })?;
            meshes.extend(vertices.iter().map(|v| {
                let [x, y, z] = v.pos.map(f32::to_bits);
                let [u, w] = v.uv.map(f32::to_bits);
                let normal = u32::from_le_bytes(v.normal.map(|n| n as u8));
                [x, y, z, u, w, v.color, normal, 0]
            }));
            Some(index as u32)
        })
    }

    /// Adds a block with `mesh`'s model at `origin`, each face lit as [`Vertex::light`], after
    /// the `cpu_vertices` of the entity stream written so far.
    pub fn push(
        &mut self,
        draws: &mut Vec<PreparedModelDraw>,
        cpu_vertices: u32,
        mesh: u32,
        origin: [f32; 3],
        lights: [u16; 6],
    ) {
        self.append(
            draws,
            cpu_vertices,
            Instance {
                origin,
                mesh,
                data: bytemuck::cast(lights),
            },
            (VERTICES / 4) as u32,
        );
    }

    /// One pair of core and glow per colour section. Keep their order in the stream.
    /// On failure nothing was staged and the caller emits the ordinary vertices.
    pub fn beacon(
        &mut self,
        draws: &mut Vec<PreparedModelDraw>,
        cpu_vertices: u32,
        origin: glam::Vec3,
        sections: &[(u32, i32)],
        time: f32,
        scale: f32,
        sprite: crate::hud::Rect,
    ) -> bool {
        let Some((&(last, _), below)) = sections.split_last() else {
            return true;
        };
        // The last section always reaches 2,048 blocks above its start. Both ends
        // must fit before adding the first instance, including for modded beams.
        let mut top = 2048u32;
        for &(_, height) in below {
            if !(0..=i32::from(u16::MAX)).contains(&height) {
                return false;
            }
            top += height as u32;
            if top > u32::from(u16::MAX) {
                return false;
            }
        }
        let mesh = if let Some(mesh) = self.beam {
            mesh
        } else {
            let index = self.meshes.len() / VERTICES;
            if index >= MESHES {
                return false;
            }
            let unit = crate::block_entity_render::unit_beam(time, sprite);
            let (core, glow) = unit.split_at(16);
            let bottom = core[1].uv[1].to_bits();
            for (a, b) in core.iter().zip(glow) {
                self.meshes.push([
                    a.pos[0].to_bits(),
                    a.pos[2].to_bits(),
                    b.pos[0].to_bits(),
                    b.pos[2].to_bits(),
                    a.uv[0].to_bits(),
                    bottom,
                    a.light,
                    crate::mesher::BRIGHT.into(),
                ]);
            }
            self.meshes.resize((index + 1) * VERTICES, [0; 8]);
            let mesh = BEAM | index as u32;
            self.beam = Some(mesh);
            mesh
        };
        let mut start = 0;
        for (rgb, height) in below.iter().copied().chain([(last, 2048)]) {
            let end = start + height as u32;
            let color = (rgb & 255) << 16 | (rgb & 0xff00) | (rgb >> 16 & 255);
            self.append(
                draws,
                cpu_vertices,
                Instance {
                    origin: origin.to_array(),
                    mesh,
                    data: [start | end << 16, scale.to_bits(), color],
                },
                8,
            );
            start = end;
        }
        true
    }

    fn append(
        &mut self,
        draws: &mut Vec<PreparedModelDraw>,
        cpu_vertices: u32,
        instance: Instance,
        quads: u32,
    ) {
        let at = self.instances.len() as u32;
        self.instances.push(instance);
        if let Some(draw) = draws.last()
            && draw.generation == RUN
            && draw.cpu_vertices == cpu_vertices
            && let Some(run) = self.runs.get_mut(draw.slot as usize)
            && run.first + run.count == at
            && run.quads == quads
        {
            run.count += 1;
            return;
        }
        draws.push(PreparedModelDraw {
            cpu_vertices,
            generation: RUN,
            slot: self.runs.len() as u32,
            instance: PreparedModelInstance::zeroed(),
        });
        self.runs.push(Run {
            first: at,
            count: 1,
            quads,
        });
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }
}

/// The pipelines and buffers of [`BlockInstances`], made when a frame first has some.
pub(super) struct BlockDraws {
    pipeline: wgpu::RenderPipeline,
    /// The same through `fs_entity_clipped`, for a world view with a clip plane.
    clipped: wgpu::RenderPipeline,
    meshes: wgpu::Buffer,
    group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    runs: Vec<Run>,
}

impl super::Renderer {
    /// The first instance needs the mesh buffer and both pipelines too.
    /// Check those allocations while the caller can still emit CPU vertices.
    pub(super) fn ensure_block_draws(&self) -> Option<&BlockDraws> {
        if let Some(draws) = self.block_draws.get() {
            return Some(draws);
        }
        let draws = frame_targets::checked(&self.device, frame_targets::Kind::Buffers, || {
            BlockDraws::new(
                &self.device,
                &self.entity_bindings,
                self.output.frame.format,
                self.output.frame.linear_light,
            )
        })?;
        Some(self.block_draws.get_or_init(|| draws))
    }

    /// Flags, beams and transient blocks share one instance buffer. A failed
    /// growth must leave enough room to draw everything already staged.
    pub fn reserve_block_instances(&self, staged: &mut BlockInstances, additional: usize) -> bool {
        staged.reserve(&self.device, additional, || {
            self.ensure_block_draws().map(|draws| &draws.instances)
        })
    }
}

impl BlockInstances {
    fn reserve<'a>(
        &mut self,
        device: &wgpu::Device,
        additional: usize,
        ready: impl FnOnce() -> Option<&'a wgpu::Buffer>,
    ) -> bool {
        if self.unavailable {
            return false;
        }
        let Some(buffer) = ready() else {
            self.unavailable = true;
            return false;
        };
        let count = self.instances.len().saturating_add(additional);
        reserve_instances(device, buffer, &mut self.replacement, count)
    }
}

impl BlockDraws {
    fn new(
        device: &wgpu::Device,
        bindings: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        linear: bool,
    ) -> Self {
        let mesh_bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Block instance meshes"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let meshes = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Block instance meshes"),
            size: MESH_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Block instance meshes"),
            layout: &mesh_bindings,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: meshes.as_entire_binding(),
            }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Block instances"),
            source: wgpu::ShaderSource::Wgsl(
                (entity_shader() + include_str!("../block_instance.wgsl")).into(),
            ),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Block instances"),
            bind_group_layouts: &[Some(bindings), Some(&mesh_bindings)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32, 2 => Uint32x3];
        let buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Instance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &attributes,
        })];
        // This attempt owns its shader and layout. A failed allocation must
        // not leave either pipeline in the device-wide cache on every retry.
        let reuse = super::reuse::Reuse::default();
        let kept = reuse.on(device);
        let factory =
            entity_pipeline_factory(&kept, &layout, &layout, &shader, &buffers, format, linear);
        // gfx.rs's `entity_pipeline`, and the world views' clipped one.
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
                vertex: "vs_block_instance",
                fragment,
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        Self {
            pipeline: make("Block instances", 128, "fs_entity"),
            clipped: make(
                "Block instances (clipped world view)",
                0,
                "fs_entity_clipped",
            ),
            meshes,
            group,
            instances: instance_buffer(device, 1024),
            runs: Vec::new(),
        }
    }

    /// Takes the frame's blocks and copies them to the GPU, leaving `staged` the last frame's
    /// room. False where there was no video memory for them.
    #[must_use]
    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        staged: &mut BlockInstances,
    ) -> bool {
        std::mem::swap(&mut self.runs, &mut staged.runs);
        if staged.instances.is_empty() {
            return true;
        }
        if !reserve_instances(
            device,
            &self.instances,
            &mut staged.replacement,
            staged.instances.len(),
        ) {
            return false;
        }
        if let Some(buffer) = staged.replacement.take() {
            self.instances = buffer;
        }
        let bytes: &[u8] = bytemuck::cast_slice(&staged.instances);
        uploads.buffer(encoder, &self.instances, 0, bytes);
        uploads.buffer(
            encoder,
            &self.meshes,
            0,
            bytemuck::cast_slice(&staged.meshes),
        );
        true
    }

    /// Draws `draw`'s run, if it is one of blocks.
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        draw: &PreparedModelDraw,
        entities: &wgpu::BindGroup,
        indices: &wgpu::Buffer,
        clipped: bool,
    ) -> bool {
        if draw.generation != RUN {
            return false;
        }
        if let Some(&Run {
            first,
            count,
            quads,
        }) = self.runs.get(draw.slot as usize)
        {
            pass.set_pipeline(if clipped {
                &self.clipped
            } else {
                &self.pipeline
            });
            pass.set_bind_group(0, entities, &[]);
            pass.set_bind_group(1, &self.group, &[]);
            // Bound at the run's first: OpenGL has no base instance.
            let offset = u64::from(first) * std::mem::size_of::<Instance>() as u64;
            pass.set_vertex_buffer(0, self.instances.slice(offset..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..quads * 6, 0, 0..count);
        }
        true
    }
}

fn reserve_instances(
    device: &wgpu::Device,
    current: &wgpu::Buffer,
    replacement: &mut Option<wgpu::Buffer>,
    count: usize,
) -> bool {
    let stride = std::mem::size_of::<Instance>();
    let buffer = replacement.as_ref().unwrap_or(current);
    if count as u64 <= buffer.size() / stride as u64 {
        return true;
    }
    let Some(room) = count.max(1024).checked_next_power_of_two() else {
        return false;
    };
    if room
        .checked_mul(stride)
        .is_none_or(|n| n as u64 > device.limits().max_buffer_size)
    {
        return false;
    }
    let Some(buffer) = frame_targets::checked(device, frame_targets::Kind::Buffers, || {
        instance_buffer(device, room)
    }) else {
        return false;
    };
    *replacement = Some(buffer);
    true
}

fn instance_buffer(device: &wgpu::Device, count: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Block instances"),
        size: (count * std::mem::size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_first_draw_keeps_the_cpu_path_until_the_next_frame() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_, device, _)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let mut blocks = BlockInstances::default();
        let buffer = instance_buffer(&device, 1);
        let ready = || frame_targets::checked(&device, frame_targets::Kind::Buffers, || &buffer);
        frame_targets::NO_ROOM.set(1);
        assert!(!blocks.reserve(&device, 1, ready));
        assert!(!blocks.reserve(&device, 1, ready));
        blocks.clear();
        assert!(blocks.reserve(&device, 1, ready));
    }

    #[test]
    fn a_failed_growth_keeps_the_blocks_already_staged() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_, device, _)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let buffer = instance_buffer(&device, 2);
        let mut next = None;
        let room = |count, next: &mut Option<wgpu::Buffer>| {
            reserve_instances(&device, &buffer, next, count)
        };
        frame_targets::NO_ROOM.set(1);
        assert!(room(2, &mut next));
        assert!(!room(3, &mut next));
        assert!(next.is_none());
        assert!(room(2, &mut next));
        assert!(room(3, &mut next));
        let grown = next.clone().unwrap();
        assert!(room(4, &mut next));
        assert!(!room(usize::MAX, &mut next));
        assert_eq!(next.as_ref(), Some(&grown));
    }

    #[test]
    fn beam_sections_stay_in_order_between_block_runs() {
        let mut blocks = BlockInstances::default();
        let mut draws = Vec::new();
        let sprite = crate::hud::Rect {
            u0: 0.25,
            u1: 0.5,
            v0: 0.125,
            v1: 0.25,
            w: 32,
            h: 32,
        };
        let block = blocks
            .mesh(7, || Some(vec![Vertex::zeroed(); VERTICES]))
            .unwrap();
        blocks.push(&mut draws, 4, block, [0.0; 3], [0; 6]);
        let beam = |b: &mut BlockInstances, d: &mut Vec<_>, sections: &[_]| {
            b.beacon(d, 4, glam::Vec3::Z, sections, 2.5, 1.25, sprite)
        };
        // Failure even at the last span must leave the whole beam to the CPU.
        assert!(!beam(
            &mut blocks,
            &mut draws,
            &[(0, 2), (0, 65535), (0, 0)]
        ));
        assert_eq!(blocks.instances.len(), 1);
        assert!(beam(
            &mut blocks,
            &mut draws,
            &[(0x112233, 7), (0xffffff, 2)]
        ));
        assert!(beam(&mut blocks, &mut draws, &[(0, 1)]));
        blocks.push(&mut draws, 4, block, [0.0; 3], [0; 6]);
        assert_eq!(draws.len(), 3);
        assert!(blocks.runs.iter().map(|r| (r.first, r.count, r.quads)).eq([
            (0, 1, 6),
            (1, 3, 8),
            (4, 1, 6)
        ]));
        assert_eq!(blocks.meshes.len(), 2 * VERTICES);
        assert_eq!(
            blocks.instances[1].data,
            [7 << 16, 1.25f32.to_bits(), 0x332211]
        );
        assert_eq!(blocks.instances[2].data[0], 7 | (2055 << 16));
        blocks.clear();
        assert!(blocks.beam.is_none());
    }

    #[test]
    fn flag_layers_share_a_pose_and_stop_before_the_uniform_is_full() {
        let face = [
            [0., 0., 0., 0., 0.],
            [16., 0., 0., 1., 0.],
            [16., 16., 0., 1., 1.],
            [0., 16., 0., 0., 1.],
        ];
        let sprite = crate::hud::Rect {
            u0: 0.,
            v0: 0.,
            u1: 1.,
            v1: 1.,
            w: 16,
            h: 16,
        };
        let mut blocks = BlockInstances::default();
        let mut draws = vec![];
        // Leave one model slot and one pose slot.
        blocks.meshes.resize((MESHES - 2) * VERTICES, [0; 8]);
        let mut flags = BannerDraws::new(&mut blocks, &mut draws, &|blocks| {
            blocks.instances.len() < 2
        });
        let pose = glam::Mat4::IDENTITY;
        assert!(flags.pose(false, &[face], pose).is_none());
        let first = flags.pose(false, &[face; 6], pose).unwrap();
        assert!(flags.layer(4, first, sprite, 0xffffffff, 240));
        assert!(flags.layer(4, first, sprite, 0xff010203, 240));
        assert!(flags.pose(true, &[face; 6], pose).is_none());
        for _ in 1..12 {
            assert_ne!(flags.pose(false, &[face; 6], pose).unwrap(), first);
        }
        assert!(flags.pose(false, &[face; 6], pose).is_none());
        assert!(!flags.layer(4, first, sprite, 0xff010204, 240));
        assert_eq!(blocks.meshes.len(), MESHES * VERTICES);
        assert_eq!(draws.len(), 1);
        assert_eq!(draws[0].cpu_vertices, 4);
        assert_eq!(blocks.instances[0].mesh, blocks.instances[1].mesh);
        assert_eq!(blocks.instances[1].data, [1f32.to_bits(), 0xff010203, 240]);
    }

    /// Blocks join one run until vertices of the entity stream come between them, which keeps
    /// the stream's draw order; only a six-faced model becomes a mesh.
    #[test]
    fn runs_break_where_the_entity_stream_continues() {
        let mut blocks = BlockInstances::default();
        let cube = vec![bytemuck::Zeroable::zeroed(); VERTICES];
        assert_eq!(blocks.mesh(7, || Some(cube.clone())), Some(0));
        assert_eq!(blocks.mesh(7, || unreachable!()), Some(0));
        assert_eq!(blocks.mesh(8, || Some(cube[..20].to_vec())), None);
        assert_eq!(blocks.mesh(9, || Some(cube.clone())), Some(1));
        let mut draws = Vec::new();
        for cpu in [0, 0, 4, 4, 4] {
            blocks.push(&mut draws, cpu, 0, [0.0; 3], [0; 6]);
        }
        assert!(
            blocks
                .runs
                .iter()
                .map(|r| (r.first, r.count, r.quads))
                .eq([(0, 2, 6), (2, 3, 6)])
        );
        assert_eq!(
            draws.iter().map(|d| d.cpu_vertices).collect::<Vec<_>>(),
            [0, 4]
        );
    }
}
