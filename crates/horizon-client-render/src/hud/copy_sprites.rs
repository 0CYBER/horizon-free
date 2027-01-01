//! The animated sprites of the sheets a pack's `core/item` samples, kept as the shared
//! atlas shows them.
//!
//! Only the sprites that changed are copied. A pack can have hundreds changing on one
//! tick, and a texture copy command for each cost about a millisecond of that frame, so
//! they go in one compute pass; without compute shaders each is a copy command.

use super::Rect;
use super::animate::{GpuGroup, dispatch, group_of, job_offsets, pipeline, size_bucket};
use smallvec::SmallVec;

/// Bytes of `hud/copy_sprites.wgsl`'s `Job`.
const JOB_BYTES: usize = 24;

/// Indices into `HudRenderer::sprite_animations`: animations can share a rectangle.
pub(crate) type Sprites = SmallVec<[usize; 1]>;

struct Copy {
    sprites: Sprites,
    from: Rect,
    to: [u32; 2],
    group: usize,
}

struct Compute {
    pipeline: wgpu::ComputePipeline,
    jobs: wgpu::Buffer,
    groups: Vec<GpuGroup>,
}

pub(crate) struct SpriteCopies {
    copies: Vec<Copy>,
    compute: Option<Compute>,
}

impl SpriteCopies {
    /// `copies`: the animations that draw into an atlas rectangle, the rectangle, and its
    /// top left texel in `sheet`.
    pub(crate) fn new(
        device: &wgpu::Device,
        atlas: &wgpu::Texture,
        sheet: &wgpu::Texture,
        copies: Vec<(Sprites, Rect, [u32; 2])>,
    ) -> Self {
        let limits = device.limits();
        let (mut keys, mut counts) = (Vec::new(), Vec::new());
        let copies: Vec<_> = copies
            .into_iter()
            .map(|(sprites, from, to)| {
                let (w, h) = from.texels((atlas.width(), atlas.height()));
                Copy {
                    sprites,
                    from,
                    to,
                    group: group_of(&mut keys, &mut counts, size_bucket(w, h), &limits),
                }
            })
            .collect();
        let compute = Compute::new(device, atlas, sheet, &counts, &limits);
        Self { copies, compute }
    }

    /// Whether the copies go in one compute pass.
    #[cfg(test)]
    pub(crate) fn compute(&self) -> bool {
        self.compute.is_some()
    }

    /// Copies the sprites flagged in `changed` (`HudRenderer::changed_sprites`).
    pub(crate) fn record(
        &mut self,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        atlas: &wgpu::Texture,
        sheet: &wgpu::Texture,
        changed: &[bool],
    ) {
        let size = (atlas.width(), atlas.height());
        for copy in &self.copies {
            if !copy.sprites.iter().any(|&sprite| changed[sprite]) {
                continue;
            }
            let Some(compute) = &mut self.compute else {
                crate::gfx::core_models::copy_sprite(encoder, atlas, copy.from, sheet, copy.to);
                continue;
            };
            let (w, h) = copy.from.texels(size);
            let x = (copy.from.u0 * size.0 as f32).round() as u32;
            let y = (copy.from.v0 * size.1 as f32).round() as u32;
            compute.groups[copy.group].push(&[x, y, copy.to[0], copy.to[1], w, h], w, h);
        }
        if let Some(compute) = &mut self.compute {
            dispatch(
                uploads,
                encoder,
                "Animated item sheet sprites",
                &compute.pipeline,
                &compute.jobs,
                JOB_BYTES,
                &mut compute.groups,
            );
        }
    }
}

impl Compute {
    fn new(
        device: &wgpu::Device,
        atlas: &wgpu::Texture,
        sheet: &wgpu::Texture,
        counts: &[usize],
        limits: &wgpu::Limits,
    ) -> Option<Self> {
        let usable = |texture: &wgpu::Texture, usage| texture.usage().contains(usage);
        if counts.is_empty()
            || !usable(sheet, wgpu::TextureUsages::STORAGE_BINDING)
            || !usable(atlas, wgpu::TextureUsages::TEXTURE_BINDING)
            || limits.max_storage_textures_per_shader_stage < 1
            || limits.max_storage_buffers_per_shader_stage < 1
        {
            return None;
        }
        let (pipeline, layout) = pipeline(
            device,
            "Animated item sheet sprites",
            include_str!("copy_sprites.wgsl"),
        )?;
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let (offsets, size) = job_offsets(counts, JOB_BYTES, limits);
        let jobs = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Animated item sheet sprite jobs"),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let [atlas, sheet] = [atlas, sheet].map(|t| t.create_view(&Default::default()));
        let groups = counts
            .iter()
            .zip(offsets)
            .map(|(&count, offset)| {
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Animated item sheet sprites"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &jobs,
                                offset,
                                size: wgpu::BufferSize::new((count * JOB_BYTES) as u64),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&atlas),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&sheet),
                        },
                    ],
                });
                GpuGroup::new(offset, bind_group, count * JOB_BYTES)
            })
            .collect();
        let memory = pollster::block_on(memory.pop());
        if let Some(e) = memory.or(pollster::block_on(validation.pop())) {
            log::warn!("Horizon renderer: animated item sheet sprites copied one by one ({e})");
            return None;
        }
        Some(Self {
            pipeline,
            jobs,
            groups,
        })
    }
}
