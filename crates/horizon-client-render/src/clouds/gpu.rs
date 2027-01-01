//! The classic cloud draw needs one instance stream, in ring order. Its count stays
//! on the GPU. OIT needs CPU sector ranges and shader packs need entity vertices;
//! those draws still use the CPU builder, as do devices without compute or indirect.
use super::{CloudMask, Input, MaskSource, MeshKey, Uniform, WALL_CELLS, frame_targets};
use crate::gfx::{pack_timing::PassTiming, upload::Uploads};
use wgpu::BufferUsages as Usage;

const LANES: u32 = 128;

/// Software adapters run the scan on the CPU. Keep the existing builder there and
/// for comparison runs on hardware.
pub(crate) fn wanted(info: &wgpu::AdapterInfo) -> bool {
    !crate::gfx::spares_software(info)
        && !matches!(
            std::env::var("HORIZON_CLOUDS_GPU").as_deref(),
            Ok("0" | "off" | "false")
        )
}

pub(crate) fn supported(adapter: &wgpu::Adapter, device: &wgpu::Device) -> bool {
    let limits = device.limits();
    adapter
        .get_downlevel_capabilities()
        .flags
        .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS | wgpu::DownlevelFlags::INDIRECT_EXECUTION)
        && limits.max_storage_buffers_per_shader_stage >= 4
        && limits.max_compute_invocations_per_workgroup >= LANES
        && limits.max_compute_workgroup_size_x >= LANES
        && limits.max_compute_workgroup_storage_size >= LANES * 4
}

#[derive(Clone)]
struct Pipelines {
    bindings: wgpu::BindGroupLayout,
    passes: [wgpu::ComputePipeline; 3],
}

impl Pipelines {
    fn new(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Option<Self> {
        if !supported(adapter, device) {
            return None;
        }
        // Some GL drivers expose compute through an extension but cannot compile the
        // generated GLSL. As with animated sprites, keep the CPU path in that case.
        frame_targets::checked(device, frame_targets::Kind::Buffers, || {
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
            let label = Some("Cloud mesh");
            let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label,
                entries: &[0, 1, 2, 3, 4].map(|binding| wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: if binding == 0 {
                            wgpu::BufferBindingType::Uniform
                        } else {
                            wgpu::BufferBindingType::Storage {
                                read_only: binding == 1,
                            }
                        },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label,
                bind_group_layouts: &[Some(&bindings)],
                ..Default::default()
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label,
                source: wgpu::ShaderSource::Wgsl(include_str!("build.wgsl").into()),
            });
            let passes = ["count", "scan", "emit"].map(|entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label,
                    layout: Some(&layout),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            });
            let internal = pollster::block_on(internal.pop());
            if let Some(error) = internal.or(pollster::block_on(validation.pop())) {
                log::warn!("Horizon renderer: building clouds on the CPU ({error})");
                return None;
            }
            Some(Self { bindings, passes })
        })?
    }
}

#[derive(Clone)]
pub(crate) struct Draw {
    pub instances: wgpu::Buffer,
    pub command: wgpu::Buffer,
    pub radius: f32,
}

impl Draw {
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.draw_indexed_indirect(&self.command, 0);
    }
}

struct Work {
    key: MeshKey,
    groups: u32,
    params: wgpu::Buffer,
    bindings: wgpu::BindGroup,
    draw: Draw,
}

impl Work {
    fn new(
        device: &wgpu::Device,
        pipelines: &Pipelines,
        mask: &wgpu::Buffer,
        key: MeshKey,
    ) -> Option<Self> {
        let radius = key.radius as u32;
        // A disc fits in the first floor(sqrt(2)*radius) Manhattan rings. The count
        // shader rejects candidates outside the disc, including the final lane padding.
        let rings = (2 * radius * radius).isqrt();
        let groups = (1 + 2 * rings * (rings + 1)).div_ceil(LANES);
        let scratch = u64::from(groups * LANES) * 4;
        // Charge the two planes to a filled cell and a side to the empty cell it
        // faces. Sides face a cell the camera may be in, so their neighbours are in the
        // square. An empty cell gets at most one side per axis, except in those cells'
        // rows/columns where it can get both. Only the inner 3x3 adds inward faces.
        let width = 2 * radius + 1;
        let both = (WALL_CELLS[1] - WALL_CELLS[0] + 1) as u32;
        let instances = u64::from(2 * width * width + 2 * both * width + 9 * 6) * 4;
        let limits = device.limits();
        let limit = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        if groups > limits.max_compute_workgroups_per_dimension || instances > limit {
            return None;
        }
        frame_targets::checked(device, frame_targets::Kind::Buffers, || {
            let buffer = |label, size, usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            };
            // `Params` is 40 bytes; OpenGL (std140) rounds the block up to 48.
            let params = buffer("Cloud key", 48, Usage::UNIFORM | Usage::COPY_DST);
            let cells = buffer("Cloud face masks and offsets", scratch, Usage::STORAGE);
            let draw = Draw {
                command: buffer(
                    "Cloud draw and group offsets",
                    20 + 4 * u64::from(groups),
                    Usage::STORAGE | Usage::INDIRECT | super::READBACK,
                ),
                instances: buffer(
                    "Cloud instances",
                    instances,
                    Usage::STORAGE | Usage::VERTEX | super::READBACK,
                ),
                radius: radius as f32 * 12.0,
            };
            let buffers = [&params, mask, &cells, &draw.command, &draw.instances];
            let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Cloud mesh"),
                layout: &pipelines.bindings,
                entries: &[0, 1, 2, 3, 4].map(|binding| wgpu::BindGroupEntry {
                    binding,
                    resource: buffers[binding as usize].as_entire_binding(),
                }),
            });
            Self {
                key,
                groups,
                params,
                bindings,
                draw,
            }
        })
    }
}

#[derive(Default)]
pub(crate) struct Builder {
    pipelines: Option<Pipelines>,
    mask: Option<(MaskSource, wgpu::Buffer)>,
    work: Option<Work>,
}

impl Builder {
    pub(super) fn new(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        previous: Option<&Self>,
    ) -> Self {
        // A resource reload reuses the device, but not the cloud texture.
        let pipelines = match previous {
            Some(builder) => builder.pipelines.clone(),
            None => Pipelines::new(adapter, device),
        };
        Self {
            pipelines,
            ..Default::default()
        }
    }

    /// A world left, or an encoder carrying uploads or dispatches was dropped.
    pub(super) fn forget(&mut self) {
        self.mask = None;
        self.work = None;
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut Uploads,
        timing: Option<&mut PassTiming>,
        input: &Input<'_>,
    ) -> Option<(Uniform, Draw)> {
        // Keep short loops on the CPU. The upper bound is the Cloud Distance slider's.
        if !(64..=128).contains(&input.range) {
            return None;
        }
        let pipelines = self.pipelines.as_ref()?;
        let (key, uniform) = input.state();
        let source = MaskSource::from(input.texture);
        if self.mask.as_ref().is_none_or(|(m, _)| *m != source) {
            let len = u64::from(source.w.checked_mul(source.h)?);
            let size = len.next_multiple_of(4);
            let limits = device.limits();
            let limit = limits
                .max_buffer_size
                .min(limits.max_storage_buffer_binding_size);
            if len == 0 || len > source.len as u64 || size > limit {
                return None;
            }
            let buffer = frame_targets::checked(device, frame_targets::Kind::Buffers, || {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Cloud occupancy"),
                    size,
                    usage: Usage::STORAGE | Usage::COPY_DST,
                    mapped_at_creation: false,
                })
            })?;
            let mut bits = CloudMask::build(input.texture).bits.into_vec();
            bits.resize(size as usize, 0);
            uploads.buffer(encoder, &buffer, 0, &bits);
            self.mask = Some((source, buffer));
            self.work = None;
        }
        let (mask, buffer) = self.mask.as_ref()?;
        if let Some(work) = &self.work
            && work.key == key
        {
            return Some((uniform, work.draw.clone()));
        }
        let _span = crate::spans::guard("cloud rebuild");
        if self
            .work
            .as_ref()
            .is_none_or(|w| w.key.radius != key.radius)
        {
            self.work = Some(Work::new(device, pipelines, buffer, key)?);
        }
        let work = self.work.as_mut()?;
        let start =
            |cell: i64, size| (cell - i64::from(key.radius)).rem_euclid(i64::from(size)) as u32;
        let [first, last] = key.wall_cells();
        let params = [
            start(key.cell_x + i64::from(key.sub_x), mask.w),
            start(key.cell_z + i64::from(key.sub_z), mask.h),
            mask.w,
            mask.h,
            key.sub_x as u32,
            key.sub_z as u32,
            key.radius as u32,
            u32::from(key.top) | (u32::from(key.bottom) << 1),
            first as u32,
            last as u32,
        ];
        uploads.buffer(encoder, &work.params, 0, bytemuck::bytes_of(&params));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Build clouds"),
            timestamp_writes: timing.and_then(|t| t.compute_writes("Build clouds")),
        });
        pass.set_bind_group(0, &work.bindings, &[]);
        for (pipeline, groups) in pipelines.passes.iter().zip([work.groups, 1, work.groups]) {
            pass.set_pipeline(pipeline);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        work.key = key;
        Some((uniform, work.draw.clone()))
    }
}
