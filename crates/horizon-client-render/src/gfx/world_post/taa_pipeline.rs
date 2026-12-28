//! Temporal resolve pipelines. Only plain, unscaled TAA can present while writing history.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::{HISTORY_FORMAT, Post, TaaResources};

pub(super) struct Present {
    pipeline: wgpu::RenderPipeline,
    truncates: Option<Arc<AtomicBool>>,
}

impl Post {
    /// A second attachment may be unavailable even where TAA itself works.
    pub(super) fn native_taa<'a>(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        res: &'a TaaResources,
    ) -> Option<&'a wgpu::RenderPipeline> {
        let present = res
            .present
            .get_or_init(|| {
                let limits = device.limits();
                if limits.max_color_attachments < 2
                    || limits.max_color_attachment_bytes_per_sample < 16
                {
                    return None;
                }
                let pipeline = gamma(
                    device,
                    &self.shader,
                    &res.pipeline_layout,
                    Some(self.format),
                )
                .ok()?;
                // A pair of identical float targets always gets the same conversion.
                let truncates = match self.format {
                    HISTORY_FORMAT => None,
                    wgpu::TextureFormat::Rgba8Unorm
                    | wgpu::TextureFormat::Bgra8Unorm
                    | wgpu::TextureFormat::Rgba8UnormSrgb
                    | wgpu::TextureFormat::Bgra8UnormSrgb => {
                        Some(rounding(device, &self.shader, encoder)?)
                    }
                    _ => return None,
                };
                Some(Present {
                    pipeline,
                    truncates,
                })
            })
            .as_ref()?;
        present
            .truncates
            .as_ref()
            .is_none_or(|ok| ok.load(Ordering::Relaxed))
            .then_some(&present.pipeline)
    }
}

/// Try a gamma-light resolve. Failure of the two-output variant keeps the copy pass.
pub(super) fn gamma(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    screen: Option<wgpu::TextureFormat>,
) -> Result<wgpu::RenderPipeline, wgpu::Error> {
    checked(device, || make(device, shader, Some(layout), false, screen))
}

fn checked<T>(device: &wgpu::Device, create: impl FnOnce() -> T) -> Result<T, wgpu::Error> {
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let value = create();
    let error = pollster::block_on(memory.pop())
        .or(pollster::block_on(internal.pop()))
        .or(pollster::block_on(validation.pop()));
    error.map_or(Ok(value), Err)
}

/// Check one fragment once, without waiting for the GPU. Until a truncating
/// store is confirmed, present by sampling history, including on map failure.
fn rounding(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    encoder: &mut wgpu::CommandEncoder,
) -> Option<Arc<AtomicBool>> {
    let size = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
    };
    let (pipeline, pixel, result) = checked(device, || {
        let pipeline = make(device, shader, None, false, None);
        let pixel = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Horizon TAA precision"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HISTORY_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let result = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Horizon TAA precision"),
            size: 8,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        (pipeline, pixel, result)
    })
    .ok()?;
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &pixel.create_view(&Default::default()),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        pixel.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &result,
            layout: Default::default(),
        },
        size,
    );
    let truncates = Arc::new(AtomicBool::new(false));
    let flag = truncates.clone();
    let read = result.clone();
    encoder.map_buffer_on_submit(&result, wgpu::MapMode::Read, .., move |status| {
        if status.is_ok() {
            if let Ok(data) = read.slice(..).get_mapped_range() {
                let expected = [0x3bff_u16, 0x37ff, 0x33ff, 0x2fff];
                flag.store(&*data == bytemuck::bytes_of(&expected), Ordering::Relaxed);
            }
            read.unmap();
        }
    });
    Some(truncates)
}

/// `fs_taa` for the 2.2-encoded world, or for a pack's linear light (its override).
pub(super) fn make(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: Option<&wgpu::PipelineLayout>,
    linear: bool,
    screen: Option<wgpu::TextureFormat>,
) -> wgpu::RenderPipeline {
    let unorm = screen.is_some_and(|f| f != HISTORY_FORMAT);
    let constants = [
        ("linear_light", f64::from(u8::from(linear))),
        ("taa_unorm", f64::from(u8::from(unorm))),
    ];
    let target = |format| wgpu::ColorTargetState {
        format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    };
    let targets = [Some(target(HISTORY_FORMAT)), screen.map(target)];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Horizon TAA"),
        layout,
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_post"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(if layout.is_none() {
                "fs_taa_rounding"
            } else if screen.is_some() {
                "fs_taa_screen"
            } else {
                "fs_taa"
            }),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            },
            targets: &targets[..if screen.is_some() { 2 } else { 1 }],
        }),
        multiview_mask: None,
        cache: None,
    })
}
