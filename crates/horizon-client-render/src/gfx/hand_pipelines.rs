//! Mods' render pipelines on the first-person hand (`BlockEntityDrawContext::shade_hand`): the
//! hand's own vertices, vertex stage, group 0, depth and blend, with a fragment stage that runs
//! the mod's function over vanilla's colour (`mod_pipelines::Pipelines::hand_shader`). Only
//! where the engine draws the hand: a shader pack's hand is the pack's.
use super::mod_pipelines::Batch;
use crate::mod_pipelines::{HAND_FRAGMENT_ENTRY, Pipelines};
use std::collections::HashMap;
use std::ops::Range;

/// What a hand draw goes into: the world's frame, with the hand in its pass, or the overlay's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Target {
    Frame,
    Overlay,
}

/// `frame` in a hand shader (`PipelineFrame`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    viewport: [f32; 2],
    time: f32,
    _pad: f32,
    eye: [f32; 4],
}

#[derive(Default)]
pub(super) struct HandPipelines {
    /// The hand's shaded quads and their pipelines' slots, in order and apart.
    ranges: Vec<(Range<u32>, u32)>,
    /// The resources' generation `built` was made for.
    generation: u64,
    /// By slot and target; `None` where the GPU refused it.
    built: HashMap<(u32, Target), Option<wgpu::RenderPipeline>>,
    frame: Option<(wgpu::Buffer, wgpu::BindGroupLayout, wgpu::BindGroup)>,
}

/// `quads` cut where `ranges` shade it: each piece with its slot, `None` for vanilla's.
fn pieces(quads: Range<u32>, ranges: &[(Range<u32>, u32)]) -> Vec<(Range<u32>, Option<u32>)> {
    let mut pieces = Vec::new();
    let mut at = quads.start;
    for (shaded, slot) in ranges {
        let start = shaded.start.max(at);
        let end = shaded.end.min(quads.end);
        if start >= end {
            continue;
        }
        if start > at {
            pieces.push((at..start, None));
        }
        pieces.push((start..end, Some(*slot)));
        at = end;
    }
    if at < quads.end {
        pieces.push((at..quads.end, None));
    }
    pieces
}

impl HandPipelines {
    pub(super) fn has_shading(&self) -> bool {
        !self.ranges.is_empty()
    }

    /// `ranges` are of the hand's vertices, whole quads each.
    pub(super) fn set_ranges(&mut self, ranges: &[(Range<u32>, u32)]) {
        self.ranges.clear();
        self.ranges.extend(
            ranges
                .iter()
                .map(|(vertices, slot)| (vertices.start / 4..vertices.end / 4, *slot)),
        );
    }

    /// Builds the pipelines this frame's ranges name, for both targets, and writes `frame`. With
    /// no `set` (no resources, or a shader pack) the whole hand draws as vanilla's.
    #[expect(
        clippy::too_many_arguments,
        reason = "the frame's device, batch, pipelines and target, none of them kept here"
    )]
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        base: &wgpu::RenderPipeline,
        batch: &Batch<'_>,
        set: Option<&Pipelines>,
        formats: [(wgpu::TextureFormat, bool); 2],
        size: [u32; 2],
        upload: &mut dyn FnMut(&wgpu::Buffer, u64, &[u8]),
    ) {
        let Some(set) = set.filter(|_| !self.ranges.is_empty()) else {
            self.ranges.clear();
            return;
        };
        if self.generation != set.generation() {
            self.generation = set.generation();
            self.built.clear();
        }
        let (buffer, layout, _) = self.frame.get_or_insert_with(|| frame_binding(device));
        upload(
            buffer,
            0,
            bytemuck::bytes_of(&FrameUniform {
                viewport: [size[0] as f32, size[1] as f32],
                time: batch.time,
                _pad: 0.0,
                eye: [0.0; 4],
            }),
        );
        for &(_, slot) in &self.ranges {
            for (target, (format, linear)) in
                [Target::Frame, Target::Overlay].into_iter().zip(formats)
            {
                self.built.entry((slot, target)).or_insert_with(|| {
                    let shader = set.hand_shader(slot)?;
                    build(device, base, layout, &shader, format, linear)
                        .map_err(|e| {
                            log::warn!("Horizon: a mod's hand pipeline is refused by the GPU: {e}");
                        })
                        .ok()
                });
            }
        }
    }

    /// Draws the hand's `quads`, which start at `first_vertex`, shaded ones with their mod's
    /// pipeline and the rest with `base`, the pass's own. Leaves `base` set.
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        base: &wgpu::RenderPipeline,
        target: Target,
        first_vertex: i32,
        quads: Range<u32>,
    ) {
        for (range, slot) in pieces(quads, &self.ranges) {
            let shaded = slot
                .and_then(|slot| self.built.get(&(slot, target))?.as_ref())
                .zip(self.frame.as_ref());
            if let Some((pipeline, (_, _, group))) = shaded {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(1, group, &[]);
            }
            let count = range.end - range.start;
            pass.draw_indexed(0..count * 6, first_vertex + (range.start * 4) as i32, 0..1);
            if shaded.is_some() {
                pass.set_pipeline(base);
            }
        }
    }
}

fn frame_binding(device: &wgpu::Device) -> (wgpu::Buffer, wgpu::BindGroupLayout, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Hand pipeline frame"),
        size: std::mem::size_of::<FrameUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Hand pipeline frame"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Hand pipeline frame"),
        layout: &layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    });
    (buffer, layout, group)
}

/// `base`, the pipeline that draws the hand, with the mod's `shader`.
fn build(
    device: &wgpu::Device,
    base: &wgpu::RenderPipeline,
    frame: &wgpu::BindGroupLayout,
    shader: &str,
    format: wgpu::TextureFormat,
    linear: bool,
) -> Result<wgpu::RenderPipeline, wgpu::Error> {
    // The shader holds a mod's text: neither kind of error may reach the uncaptured handler.
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Hand pipeline"),
        source: wgpu::ShaderSource::Wgsl(shader.into()),
    });
    let entity = base.get_bind_group_layout(0);
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Hand pipeline"),
        bind_group_layouts: &[Some(&entity), Some(frame)],
        ..Default::default()
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Hand pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_entity"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<super::Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &super::ENTITY_ATTRIBUTES,
            })],
        },
        primitive: Default::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: super::ENTITY_BIAS,
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(HAND_FRAGMENT_ENTRY),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &super::linear_blend::frame_constants(format, linear),
                ..Default::default()
            },
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let internal = pollster::block_on(internal.pop());
    match pollster::block_on(validation.pop()).or(internal) {
        Some(error) => Err(error),
        None => Ok(pipeline),
    }
}
