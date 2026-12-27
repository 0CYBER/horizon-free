//! Resolution scale, FXAA and TAA (Horizon settings): the world renders into its
//! own target at the scaled size, then one full-screen pass copies or
//! anti-aliases it onto the screen, under the hand and HUD. With none on,
//! the world renders straight to the screen.
//!
//! TAA jitters the world's projection by a sub-pixel offset each frame and blends
//! the frame into a history reprojected through the depth buffer: its motion
//! vectors are the camera's, so what moves on its own leans on the neighbourhood
//! clamp alone.

use glam::{DMat4, DVec3, Mat4, Vec2};
use std::cell::Cell;

use super::world_warp::{WarpedMotion, WorldWarp};

/// The least a world is scaled to when memory runs out.
const MIN_SCALE: f32 = 0.25;
/// The TAA history format: 8 bits would band as frames accumulate.
const HISTORY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

struct WorldTarget {
    size: [u32; 2],
    color: wgpu::TextureView,
    depth_texture: wgpu::Texture,
    depth: wgpu::TextureView,
    group: wgpu::BindGroup,
    taa: Option<History>,
    /// The world resolved, at `resolved_size`, made on first use (`resolved`); `Some(None)`
    /// where there was no video memory for it, until the target is made again.
    resolved: Option<Option<wgpu::TextureView>>,
}

/// Dedicated output target for an external native upscaler (`render_slots::upscale`).
/// Kept separate from TAA's ping-pong `history[0..2]` so declining a frame never blends
/// against a mod's previous output.
struct ExternalOutput {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    show: wgpu::BindGroup,
}

/// TAA's two history textures at the output size (the world's, times the upscale), written
/// in turn: `resolve[i]` writes `history[i]` from the world and `history[1 - i]`; `show[i]`
/// copies `history[i]` to the screen.
struct History {
    size: [u32; 2],
    history: [wgpu::TextureView; 2],
    resolve: [wgpu::BindGroup; 2],
    show: [wgpu::BindGroup; 2],
    external: Option<ExternalOutput>,
    /// `resolve` reading another picture than the world, and that picture
    /// (`Post::set_taa_source`).
    source: Option<(wgpu::TextureView, [wgpu::BindGroup; 2])>,
}

/// TAA's resolve groups for reading `color` (and `depth`), writing `history[i]` from
/// `history[1 - i]`.
fn taa_groups(
    device: &wgpu::Device,
    res: &TaaResources,
    sampler: &wgpu::Sampler,
    color: &wgpu::TextureView,
    history: &[wgpu::TextureView; 2],
    depth: &wgpu::TextureView,
) -> [wgpu::BindGroup; 2] {
    [0, 1].map(|i| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Horizon TAA"),
            layout: &res.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(color),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&history[1 - i]),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: res.uniform.as_entire_binding(),
                },
            ],
        })
    })
}

/// `world_post.wgsl`'s `Taa`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TaaUniform {
    /// This frame's unjittered clip space to the previous frame's.
    reproject: [[f32; 4]; 4],
    /// xy: this frame's jitter in clip space; z: 1 when the history is unusable.
    jitter: [f32; 4],
    /// The camera motion when a world warp bends either frame (`WarpedMotion`), which
    /// `reproject` cannot carry; zero otherwise.
    motion: WarpedMotion,
}

/// TAA's GPU resources, absent when the device cannot compile the shader.
struct TaaResources {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    /// `pipeline` for a pack's linear light, made with its first picture (`set_taa_source`).
    linear: Option<wgpu::RenderPipeline>,
    pipeline_layout: wgpu::PipelineLayout,
    uniform: wgpu::Buffer,
}

/// One frame handed to an upscaler backend: the jittered world at `render_size` and what
/// it needs to rebuild it at `output_size`: the camera's motion (`reproject`), and per pixel
/// (`motion_field`) for a native mod's upscaler.
// Only TAA reads it so far; a vendor backend reads the rest (#12918).
#[allow(dead_code)]
#[derive(Clone, Copy)]
pub(super) struct UpscaleFrame<'a> {
    /// The world's colour, rendered with this frame's jitter.
    pub color: &'a wgpu::TextureView,
    /// The world's depth, at `render_size`.
    pub depth: &'a wgpu::TextureView,
    pub render_size: [u32; 2],
    pub output_size: [u32; 2],
    /// The jitter in clip space, as added to the projection.
    pub jitter_clip: [f32; 2],
    /// The same jitter in rendered pixels, y down.
    pub jitter_pixels: [f32; 2],
    /// This frame's unjittered clip space to the previous frame's.
    pub reproject: [[f32; 4]; 4],
    /// The same through a world warp, when either frame is bent (`WarpedMotion::is_warped`).
    pub motion: WarpedMotion,
    /// The history is unusable: a cut, a resize, a frame without the upscaler.
    pub reset: bool,
    /// Frames jittered so far.
    pub index: u32,
    /// Per-pixel motion at `render_size` (`motion_field`): xy the top-left UV each surface had
    /// last frame less the one it has now, without the jitter (the sky's from the pixel's
    /// centre, a sub-pixel error while the view turns); z 1 on an entity; w 1 where nothing
    /// matches last frame. Only for a hooked `native_upscale`: TAA reads `reproject` alone.
    pub motion_field: Option<&'a wgpu::TextureView>,
    /// `color` is a pack's linear light, not the 2.2-encoded world.
    pub linear: bool,
}

struct ExternalUpscaler<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    depth_texture: &'a wgpu::Texture,
    listener: crate::render_slots::upscale::Draw,
    head: &'a std::sync::Mutex<Vec<wgpu::CommandBuffer>>,
    handled: Cell<bool>,
    skip_sharpen: Cell<bool>,
}

impl UpscalerBackend for ExternalUpscaler<'_> {
    type Target = History;

    fn name(&self) -> &'static str {
        "NativeUpscale"
    }

    fn resolve<'t>(
        &self,
        _uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        frame: &UpscaleFrame<'_>,
        target: &'t History,
        _timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> &'t wgpu::BindGroup {
        let external = target
            .external
            .as_ref()
            .expect("external output allocated when hooked");
        let mut head = self
            .head
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut hook_frame = crate::render_slots::upscale::NativeUpscale::new(
            self.device,
            self.queue,
            encoder,
            &mut head,
            frame.color.texture(),
            frame.color,
            self.depth_texture,
            frame.depth,
            &external.texture,
            &external.view,
            frame.color.texture().format(),
            // The TAA world target is always 2.2-encoded (docs/hdr-passes.md Rules 3 & 4), a
            // pack's picture linear.
            frame.linear,
            frame.render_size,
            frame.output_size,
            frame.jitter_clip,
            frame.jitter_pixels,
            frame.reproject,
            frame.reset,
            frame.index,
            frame.motion_field,
            1.0,
        );
        (self.listener)(&mut hook_frame);
        self.handled.set(hook_frame.is_handled());
        self.skip_sharpen.set(hook_frame.wants_skip_sharpen());
        &external.show
    }
}

/// Something that turns the jittered low-resolution world into the output picture.
/// TAA (`TaaResources`) is the only backend; `Target` is the per-size state a backend
/// keeps beside the world target (TAA's history textures).
pub(super) trait UpscalerBackend {
    type Target;
    /// The name its GPU timing is shown under.
    fn name(&self) -> &'static str;
    /// Write this frame's output and return the bind group that shows it (`draw_onto`).
    fn resolve<'t>(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        frame: &UpscaleFrame<'_>,
        target: &'t Self::Target,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> &'t wgpu::BindGroup;
}

impl UpscalerBackend for TaaResources {
    type Target = History;

    fn name(&self) -> &'static str {
        "TAA"
    }

    fn resolve<'t>(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        frame: &UpscaleFrame<'_>,
        taa: &'t History,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> &'t wgpu::BindGroup {
        // The resolve bind group already samples `frame.color` and `frame.depth`.
        let i = (frame.index % 2) as usize;
        let uniform = TaaUniform {
            reproject: frame.reproject,
            jitter: [
                frame.jitter_clip[0],
                frame.jitter_clip[1],
                if frame.reset { 1.0 } else { 0.0 },
                0.0,
            ],
            motion: frame.motion,
        };
        uploads.buffer(encoder, &self.uniform, 0, bytemuck::bytes_of(&uniform));
        let attachments = [Some(wgpu::RenderPassColorAttachment {
            view: &taa.history[i],
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Horizon TAA"),
            timestamp_writes: timing.and_then(|t| t.writes(self.name())),
            color_attachments: &attachments,
            ..Default::default()
        });
        pass.set_pipeline(if frame.linear {
            self.linear.as_ref().expect("made by set_taa_source")
        } else {
            &self.pipeline
        });
        let group = taa.source.as_ref().map_or(&taa.resolve[i], |(_, g)| &g[i]);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        &taa.show[i]
    }
}

pub struct Post {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    copy: wgpu::RenderPipeline,
    fxaa: wgpu::RenderPipeline,
    /// Contrast-adaptive sharpening of TAA's upscaled picture: the jittered frames are
    /// spread over more output pixels, and the blend softens edges.
    sharpen: wgpu::RenderPipeline,
    /// The strength `sharpen` was built with (`set_sharpness`), and what rebuilding it takes.
    sharpness: f32,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    /// World resolution relative to the window (0.5..=2.0).
    pub scale: f32,
    pub antialias: bool,
    pub taa: bool,
    /// Output pixels per rendered pixel while TAA is on (1: native): the world renders
    /// this much smaller and TAA rebuilds it at the resolution scale's size.
    pub upscale: f32,
    /// `upscale` is held at 1 (`hold_upscale`): a native pack's world gets TAA at its own size,
    /// where its `[tonemap]` reads `previous` (`Capabilities::engine_upscale`).
    upscale_held: bool,
    /// TAA runs this frame (`jitter`): not on the title screen, under a `shaders/` pack, or
    /// under a native one the renderer doesn't resolve (`Capabilities::engine_resolve`).
    taa_on: bool,
    /// The world is jittered this frame: with `taa_on`, or for a native pack that resolves its
    /// own (`Capabilities::jitter`), which reads the offset in `frame.jitter`.
    jitter_on: bool,
    target: Option<WorldTarget>,
    taa_resources: Option<TaaResources>,
    /// Frames jittered so far (the Halton index), and which history the next resolve writes.
    taa_frame: u32,
    /// The last TAA frame's unjittered `view_proj` and camera, `None` once a frame ran without it.
    taa_previous: Option<(DMat4, DVec3, Option<WorldWarp>)>,
    /// Last frame's camera and how far it had moved, and whether this frame's has cut.
    camera_step: Option<(DVec3, DVec3)>,
    camera_cut: bool,
    taa_this_frame: TaaUniform,
    light_key: Option<LightKey>,
    /// Whether the previous upscaled frame was handled by an external native mod.
    external_was_active: Cell<bool>,
    /// What an external upscaler has run ahead of the rest of the frame (`NativeUpscale::insert`).
    head: std::sync::Mutex<Vec<wgpu::CommandBuffer>>,
    /// This frame's per-pixel motion (`resolve_motion`), and the pass that writes it.
    motion: Option<wgpu::TextureView>,
    motion_field: Option<super::motion_field::MotionField>,
}

/// What the colour TAA's history keeps was drawn under: a change makes the history unusable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum LightKey {
    /// No pack: HDR's gain bakes `settings` into the colour (`[0; 4]` without it).
    Engine { gain: bool, settings: [f32; 4] },
    /// A native (API 0.2) pack's frame, lit for the display its `Frame` describes.
    Pack(super::output::DisplayValues),
}

impl LightKey {
    /// A frame without a pack. Without gain the settings don't change the colour: the
    /// history stays through a change of them alone.
    pub(super) fn engine(gain: bool, settings: [f32; 4]) -> Self {
        let settings = if gain { settings } else { [0.0; 4] };
        Self::Engine { gain, settings }
    }
}

/// world_post.wgsl with the world warp's functions, which TAA reprojects through.
fn shader() -> String {
    super::world_warp::with_warp(include_str!("../world_post.wgsl"))
}

impl Post {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon post"),
            source: wgpu::ShaderSource::Wgsl(shader().into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Horizon post bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let texture = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Horizon post"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = |entry: &str, layout: &wgpu::PipelineLayout, format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Horizon post"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_post"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let taa_resources = {
            let taa_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Horizon TAA bindings"),
                entries: &[
                    texture(0, float),
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    texture(2, float),
                    // A depth view through an unfilterable float binding: the
                    // texel is the same, and the GLSL backend can read it.
                    texture(3, wgpu::TextureSampleType::Float { filterable: false }),
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let taa_pipeline_layout =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Horizon TAA"),
                    bind_group_layouts: &[Some(&taa_layout)],
                    ..Default::default()
                });
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
            let taa_pipeline = taa_pipeline(device, &shader, &taa_pipeline_layout, false);
            let internal = pollster::block_on(internal.pop());
            match internal.or(pollster::block_on(validation.pop())) {
                None => {
                    let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Horizon TAA"),
                        size: std::mem::size_of::<TaaUniform>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    Some(TaaResources {
                        layout: taa_layout,
                        pipeline: taa_pipeline,
                        linear: None,
                        pipeline_layout: taa_pipeline_layout,
                        uniform,
                    })
                }
                Some(e) => {
                    log::warn!("Horizon renderer: temporal anti-aliasing unavailable ({e})");
                    None
                }
            }
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Horizon post"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            shader: shader.clone(),
            pipeline_layout: pipeline_layout.clone(),
            copy: pipeline("fs_copy", &pipeline_layout, format),
            fxaa: pipeline("fs_fxaa", &pipeline_layout, format),
            sharpen: sharpen_pipeline(device, &shader, &pipeline_layout, format, 0.85),
            sharpness: 0.85,
            layout,
            sampler,
            format,
            scale: 1.0,
            antialias: false,
            taa: false,
            upscale: 1.0,
            upscale_held: false,
            taa_on: false,
            jitter_on: false,
            target: None,
            taa_resources,
            taa_frame: 0,
            taa_previous: None,
            camera_step: None,
            camera_cut: false,
            taa_this_frame: bytemuck::Zeroable::zeroed(),
            light_key: None,
            external_was_active: Cell::new(false),
            head: std::sync::Mutex::default(),
            motion: None,
            motion_field: None,
        }
    }

    // History stores baked light, so a change must reject it before jitter records the next frame.
    pub(super) fn baked_light(&mut self, key: LightKey) {
        if self.light_key != Some(key) {
            self.taa_previous = None;
            self.light_key = Some(key);
        }
    }

    /// TAA's next frame starts without history: what it kept was drawn by another pipeline.
    pub(super) fn forget_history(&mut self) {
        self.taa_previous = None;
        self.external_was_active.set(false);
        // A pack's picture (`set_taa_source`) may be of the pipeline that stopped.
        if let Some(taa) = self.target.as_mut().and_then(|t| t.taa.as_mut()) {
            taa.source = None;
        }
    }

    /// An export starts a new sequence, including its Halton phase and history slot.
    pub(super) fn reset_temporal_sequence(&mut self) {
        self.forget_history();
        self.taa_frame = 0;
    }

    /// Holds TAA's upscaling at 1 (`held`) or lets the Upscaling setting apply again. Set
    /// before a native pack's first frame, so that its world's size, TAA's history and the
    /// culling agree from it on.
    pub(super) fn hold_upscale(&mut self, held: bool) {
        self.upscale_held = held;
    }

    /// The upscaling TAA applies: `upscale`, or 1 while it is held.
    fn taa_upscale(&self) -> f32 {
        if self.upscale_held { 1.0 } else { self.upscale }
    }

    /// Whether TAA is supported on this GPU/backend.
    pub fn supports_taa(&self) -> bool {
        self.taa_resources.is_some()
    }

    /// The world's rendered size and the size it is shown at (TAA's history), smaller by the
    /// upscaling ratio `pack` renders it for (`prepare`).
    fn sizes(&self, window: [u32; 2], pack: bool) -> ([u32; 2], [u32; 2]) {
        let upscale = if pack {
            self.upscale
        } else if self.taa_on {
            self.taa_upscale()
        } else {
            1.0
        };
        self.sizes_with_upscale(window, upscale)
    }

    fn sizes_with_upscale(&self, window: [u32; 2], upscale: f32) -> ([u32; 2], [u32; 2]) {
        sizes(window, self.scale, upscale)
    }

    /// The size a native (API 0.2) pack's world draws at: it always has a target (`prepare`'s
    /// `always`) at TAA's sizes, not a `shaders/` pack's. Smaller by the Upscaling ratio only
    /// where TAA upscales it (`upscaled`: `Capabilities::engine_upscale`); `upscale` is 1
    /// while TAA is off.
    pub(super) fn pack_render_size(&self, window: [u32; 2], upscaled: bool) -> [u32; 2] {
        let upscale = if upscaled { self.upscale } else { 1.0 };
        self.sizes_with_upscale(window, upscale).0
    }

    /// The scaled world's depth where it was drawn at `size`, the window's: what post effects
    /// read when 4x MSAA drew the world there.
    pub(super) fn depth_at(&self, size: [u32; 2]) -> Option<&wgpu::TextureView> {
        (self.target.as_ref())
            .filter(|t| t.size == size)
            .map(|t| &t.depth)
    }

    /// The next TAA frame's input size, even before its first jitter or resize.
    pub(super) fn taa_render_size(&self, window: [u32; 2]) -> [u32; 2] {
        self.sizes_with_upscale(window, self.taa_upscale()).0
    }

    /// TAA's sub-pixel jitter this frame, as a clip-space matrix to multiply into the
    /// world's projection (identity while neither `on`, TAA, nor `pack` is); `view_proj` is the
    /// unjittered projection, relative to `camera`, drawn bent by `warp`. `pack`: a native pack
    /// resolves the world itself and asks for the offset alone (`Capabilities::jitter`), at the
    /// world's size, with no resolve or history of TAA's. Call it before `prepare`, once per
    /// frame.
    pub fn jitter(
        &mut self,
        window: [u32; 2],
        on: bool,
        pack: bool,
        view_proj: Mat4,
        camera: DVec3,
        warp: Option<WorldWarp>,
    ) -> Mat4 {
        let step = self.camera_step.map_or(DVec3::ZERO, |(c, _)| camera - c);
        self.camera_cut = self.camera_step.is_some_and(|(_, s)| camera_cut(s, step));
        self.camera_step = Some((camera, step));
        self.taa_on = on && self.taa && self.taa_resources.is_some();
        self.motion = None;
        self.jitter_on = self.taa_on || pack;
        if !self.jitter_on {
            self.taa_previous = None;
            return Mat4::IDENTITY;
        }
        self.taa_frame = self.taa_frame.wrapping_add(1);
        let (size, _) = self.sizes(window, false);
        // Halton (2, 3) over 8 frames per output pixel (FSR's count), in rendered
        // pixels around the centre.
        let upscale = if self.taa_on { self.taa_upscale() } else { 1.0 };
        let phases = (8.0 * upscale * upscale).ceil() as u32;
        let i = self.taa_frame % phases + 1;
        let offset = Vec2::new(halton(i, 2), halton(i, 3)) - 0.5;
        let jitter = offset * 2.0 / Vec2::new(size[0] as f32, size[1] as f32);
        if !self.taa_on {
            self.taa_previous = None;
            self.taa_this_frame = TaaUniform {
                reproject: Mat4::IDENTITY.to_cols_array_2d(),
                jitter: [jitter.x, jitter.y, 1.0, 0.0],
                motion: bytemuck::Zeroable::zeroed(),
            };
            return Mat4::from_translation(jitter.extend(0.0));
        }
        let current = view_proj.as_dmat4();
        let warp = warp.filter(WorldWarp::is_valid);
        let previous = self.taa_previous.filter(|_| !self.camera_cut);
        let (reproject, motion, reset) = match previous {
            Some((previous, previous_camera, previous_warp)) => (
                reprojection(previous, previous_camera, current, camera),
                WarpedMotion::new(
                    (previous, previous_camera, previous_warp),
                    (current, camera, warp),
                ),
                0.0,
            ),
            None => (DMat4::IDENTITY, bytemuck::Zeroable::zeroed(), 1.0),
        };
        self.taa_previous = Some((current, camera, warp));
        self.taa_this_frame = TaaUniform {
            reproject: reproject.as_mat4().to_cols_array_2d(),
            jitter: [jitter.x, jitter.y, reset, 0.0],
            motion,
        };
        Mat4::from_translation(jitter.extend(0.0))
    }

    /// This frame's jitter in clip space, the translation `jitter` multiplies into the
    /// projection (`frame.jitter` of a 0.2 pack); zero while the world isn't jittered.
    pub fn jitter_clip(&self) -> [f32; 2] {
        let j = self.taa_this_frame.jitter;
        if self.jitter_on {
            [j[0], j[1]]
        } else {
            [0.0; 2]
        }
    }

    /// This frame's jitter in rendered pixels, y down (FSR's `jitterOffset`); zero
    /// while the world isn't jittered.
    pub fn jitter_pixels(&self) -> [f32; 2] {
        let Some(size) = self.size().filter(|_| self.jitter_on) else {
            return [0.0; 2];
        };
        let j = self.taa_this_frame.jitter;
        [j[0] * size[0] as f32 * 0.5, -j[1] * size[1] as f32 * 0.5]
    }

    /// Whether the next `prepare` call with these inputs will drop or replace
    /// the current scaled target, so callers holding its depth view (such as
    /// occlusion culling's Hi-Z pyramid) can release it before allocation.
    pub(super) fn will_replace_target(&self, window: [u32; 2], always: bool, pack: bool) -> bool {
        let Some(target) = &self.target else {
            return false;
        };
        if self.scale == 1.0 && !self.antialias && !self.taa_on && !always {
            return true;
        }
        let (size, output) = self.sizes(window, pack);
        let history_size = self.taa_on.then_some(output);
        target.size != size || target.taa.as_ref().map(|h| h.size) != history_size
    }

    /// The size of the world target the next `prepare` with these inputs
    /// will use: the window itself when `prepare` draws straight to the
    /// screen (no target is created), else the scaled target's size — which
    /// differs from the window even when no target exists yet, e.g. the
    /// resolution scale was just lowered from 1.
    pub(super) fn incoming_size(&self, window: [u32; 2], always: bool, pack: bool) -> [u32; 2] {
        if self.scale == 1.0 && !self.antialias && !self.taa_on && !always {
            return window;
        }
        self.sizes(window, pack).0
    }

    /// The world's colour and depth targets this frame, or `None` to draw
    /// it straight to the screen.
    /// `always`: a target even at scale 1 without anti-aliasing (a shader pack reads it).
    /// `pack`: a `shaders/` pack reads the world, so it renders at the Upscaling ratio's share
    /// of the window — the pack's own copy of it stretches the smaller picture back, and TAA,
    /// which would divide for the same reason, never runs under it. Frame generation and a
    /// native (API 0.2) pack also read the world but stretch nothing themselves: `false` keeps
    /// them, and a frame without a pack, at TAA's sizes.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        window: [u32; 2],
        always: bool,
        pack: bool,
    ) -> Option<(wgpu::TextureView, wgpu::TextureView)> {
        if self.scale == 1.0 && !self.antialias && !self.taa_on && !always {
            self.target = None;
            return None;
        }
        // The old target goes first: a slider drag would otherwise hold the old and the new
        // targets together, and the sum is what runs a small GPU out of memory.
        loop {
            let (size, output) = self.sizes(window, pack);
            let history_size = self.taa_on.then_some(output);
            if self
                .target
                .as_ref()
                .is_some_and(|t| t.size == size && t.taa.as_ref().map(|h| h.size) == history_size)
            {
                break;
            }
            self.target = None;
            // Errors raised are fatal, so catch an out-of-memory one and scale down. A texture
            // that failed is invalid, so its view fails validation too: catch that as well.
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let target = self.build_target(device, size, history_size);
            let error = pollster::block_on(memory.pop()).or(pollster::block_on(validation.pop()));
            if error.is_none() {
                // New textures: no history yet.
                self.taa_this_frame.jitter[2] = 1.0;
                self.target = Some(target);
                break;
            }
            drop(target);
            if self.scale <= MIN_SCALE {
                log::warn!(
                    "Horizon renderer: no video memory for the scaled world at {size:?} ({}); drawing at the window's size",
                    error.map_or_else(String::new, |e| e.to_string())
                );
                self.scale = 1.0;
                self.target = None;
                return None;
            }
            let reduced = (self.scale * 0.75).max(MIN_SCALE);
            log::warn!(
                "Horizon renderer: out of video memory for the scaled world at {size:?}; resolution scale {:.2} -> {reduced:.2} ({})",
                self.scale,
                error.map_or_else(String::new, |e| e.to_string())
            );
            self.scale = reduced;
            if self.scale == 1.0 && !self.antialias && !self.taa_on && !always {
                return None;
            }
        }
        self.target
            .as_ref()
            .map(|t| (t.color.clone(), t.depth.clone()))
    }

    /// The world's colour and depth targets at `size`, and TAA's history when `history_size`
    /// is set.
    fn build_target(
        &self,
        device: &wgpu::Device,
        size: [u32; 2],
        history_size: Option<[u32; 2]>,
    ) -> WorldTarget {
        {
            let make_tex = |label, size: [u32; 2], format, usage| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
            };
            // COPY_SRC: a native pack's material stage reads copies of them (`opaque_depth`,
            // `opaque_color`).
            let sampled = wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC;
            let color_texture = make_tex("Scaled world", size, self.format, sampled);
            let color = color_texture.create_view(&Default::default());
            // TEXTURE_BINDING: occlusion culling and TAA read it.
            let depth_texture = make_tex(
                "Scaled world depth",
                size,
                wgpu::TextureFormat::Depth32Float,
                sampled | wgpu::TextureUsages::COPY_SRC,
            );
            let depth = depth_texture.create_view(&Default::default());
            let group = self.bind(device, &color);
            let taa = history_size.and_then(|output| {
                let res = self.taa_resources.as_ref()?;
                let history = [0, 1].map(|_| {
                    make_tex("TAA history", output, HISTORY_FORMAT, sampled)
                        .create_view(&Default::default())
                });
                let resolve = taa_groups(device, res, &self.sampler, &color, &history, &depth);
                let show = [0, 1].map(|i| self.bind(device, &history[i]));
                let external = crate::render_slots::upscale::is_installed().then(|| {
                    let ext_usage = wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::COPY_SRC
                        | wgpu::TextureUsages::COPY_DST;
                    let texture =
                        make_tex("External upscale output", output, HISTORY_FORMAT, ext_usage);
                    let view = texture.create_view(&Default::default());
                    let show = self.bind(device, &view);
                    ExternalOutput {
                        texture,
                        view,
                        show,
                    }
                });
                Some(History {
                    size: output,
                    history,
                    resolve,
                    show,
                    external,
                    source: None,
                })
            });
            WorldTarget {
                size,
                color,
                depth_texture,
                depth,
                group,
                taa,
                resolved: None,
            }
        }
    }

    /// The Upscaling Sharpness setting, 0..=1: rebuilds the sharpen pipeline when it changed.
    pub fn set_sharpness(&mut self, device: &wgpu::Device, sharpness: f32) {
        let sharpness = sharpness.clamp(0.0, 1.0);
        if sharpness != self.sharpness {
            self.sharpen = sharpen_pipeline(
                device,
                &self.shader,
                &self.pipeline_layout,
                self.format,
                sharpness,
            );
            self.sharpness = sharpness;
        }
    }

    /// A target in the world's format for `finish` or the sharpening to draw onto, where
    /// something after it reads the world resolved (a native pack without a post chain,
    /// #16126), at `resolved_size`. Made on first use, and dropped with the world's target.
    /// None where there is no video memory for it: the pack then reads the world without FXAA,
    /// or TAA's history unsharpened.
    pub(super) fn resolved(&mut self, device: &wgpu::Device) -> Option<wgpu::TextureView> {
        let format = self.format;
        let size = self.resolved_size()?;
        let target = self.target.as_mut()?;
        let view = target.resolved.get_or_insert_with(|| {
            // As the world's own target: an error raised is fatal, so catch running out of
            // memory, and the failed texture's view failing validation.
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let view = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Resolved world"),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default());
            let error = pollster::block_on(memory.pop()).or(pollster::block_on(validation.pop()));
            if let Some(error) = error {
                log::warn!(
                    "Horizon renderer: no video memory for the shader pack's FXAA or sharpening at {size:?}; drawing it without ({error})"
                );
                return None;
            }
            Some(view)
        });
        view.clone()
    }

    /// The size of the world's own target, when it has one.
    pub fn size(&self) -> Option<[u32; 2]> {
        self.target.as_ref().map(|t| t.size)
    }

    /// The size of the world resolved (`resolve_taa`, `resolved`): TAA's history's, which its
    /// upscaling makes larger than the world's, else the world's target's.
    pub(super) fn resolved_size(&self) -> Option<[u32; 2]> {
        let target = self.target.as_ref()?;
        Some(target.taa.as_ref().map_or(target.size, |h| h.size))
    }

    /// Bindings that copy (or anti-alias) `view` onto the screen in `finish_with`.
    pub fn bind(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Horizon post"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    /// Resolve `frame` through an installed `native_upscale` backend (via [`UpscalerBackend`])
    /// when not world-warped, falling back to [`TaaResources`] with a history reset on handoff.
    /// Returns `(show_bind_group, handled_by_external, skip_sharpen)`.
    fn resolve_upscaler<'t>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        target: &'t WorldTarget,
        res: &TaaResources,
        frame: UpscaleFrame<'_>,
        taa: &'t History,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> (&'t wgpu::BindGroup, bool, bool) {
        self.resolve_upscaler_with(
            device,
            queue,
            uploads,
            encoder,
            target,
            res,
            frame,
            taa,
            timing,
            crate::render_slots::upscale::listener(),
        )
    }

    fn resolve_upscaler_with<'t>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        target: &'t WorldTarget,
        res: &TaaResources,
        mut frame: UpscaleFrame<'_>,
        taa: &'t History,
        mut timing: Option<&mut super::pack_timing::PassTiming>,
        listener: Option<crate::render_slots::upscale::Draw>,
    ) -> (&'t wgpu::BindGroup, bool, bool) {
        if !frame.motion.is_warped()
            && taa.external.is_some()
            && let Some(listener) = listener
        {
            let mut ext_frame = frame;
            if !self.external_was_active.get() {
                ext_frame.reset = true;
            }
            let ext = ExternalUpscaler {
                device,
                queue,
                depth_texture: &target.depth_texture,
                listener,
                head: &self.head,
                handled: Cell::new(false),
                skip_sharpen: Cell::new(false),
            };
            let shown = ext.resolve(uploads, encoder, &ext_frame, taa, timing.as_deref_mut());
            if ext.handled.get() {
                self.external_was_active.set(true);
                return (shown, true, ext.skip_sharpen.get());
            }
        }
        if self.external_was_active.replace(false) {
            frame.reset = true;
        }
        let shown = res.resolve(uploads, encoder, &frame, taa, timing);
        (shown, false, false)
    }

    /// The command buffers to submit ahead of the frame's encoder, in order.
    pub(super) fn take_head(&self) -> Vec<wgpu::CommandBuffer> {
        std::mem::take(
            &mut *self
                .head
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Draw the scaled world onto `screen`, through an external upscaler or TAA when this frame's
    /// `jitter` had it on.
    pub fn finish(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        mut timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(target) = &self.target else { return };
        let Some((res, frame, taa)) = self.taa_frame() else {
            self.external_was_active.set(false);
            self.finish_with(encoder, screen, &target.group, timing.as_deref_mut());
            return;
        };
        let (shown, _, skip_sharpen) = self.resolve_upscaler(
            device,
            queue,
            uploads,
            encoder,
            target,
            res,
            frame,
            taa,
            timing.as_deref_mut(),
        );
        let pipeline = if self.taa_upscale() > 1.0 && !skip_sharpen {
            &self.sharpen
        } else {
            &self.copy
        };
        self.draw_onto(encoder, screen, shown, pipeline, timing);
    }

    /// TAA's resolve of this frame, when `jitter` had it on: the world anti-aliased, for a
    /// native pack's output to read in the world's place (#16126). At the world's size while
    /// the upscaling is held (`hold_upscale`), the history itself. Upscaled, the history
    /// sharpened as without a pack, at its size onto `resolved`, or unsharpened where there is
    /// no video memory for that.
    pub(super) fn resolve_taa_staged(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        mut timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> Option<wgpu::TextureView> {
        // Made only for a frame TAA resolves.
        let sharpened = (self.taa_frame().is_some() && self.taa_upscale() > 1.0)
            .then(|| self.resolved(device))
            .flatten();
        let target = self.target.as_ref()?;
        let (res, frame, taa) = self.taa_frame()?;
        let frame_index = frame.index;
        let (shown, external_handled, skip_sharpen) = self.resolve_upscaler(
            device,
            queue,
            uploads,
            encoder,
            target,
            res,
            frame,
            taa,
            timing.as_deref_mut(),
        );
        let Some(sharpened) = sharpened.filter(|_| !skip_sharpen) else {
            if external_handled {
                return taa.external.as_ref().map(|ext| ext.view.clone());
            }
            return Some(taa.history[(frame_index % 2) as usize].clone());
        };
        self.draw_onto(encoder, &sharpened, shown, &self.sharpen, timing);
        Some(sharpened)
    }

    /// Has TAA read `source` in the world's place from now on: a native pack's last `[[post]]`
    /// pass, drawn at the world's size (`[frame] antialiasing = "engine"`). Kept until the
    /// history is forgotten or the world's target is made again, which read the world.
    pub(super) fn set_taa_source(&mut self, device: &wgpu::Device, source: &wgpu::TextureView) {
        let (Some(target), Some(res)) = (self.target.as_mut(), self.taa_resources.as_mut()) else {
            return;
        };
        let Some(taa) = target.taa.as_mut() else {
            return;
        };
        if res.linear.is_none() {
            let layout = &res.pipeline_layout;
            res.linear = Some(taa_pipeline(device, &self.shader, layout, true));
        }
        if taa.source.as_ref().is_none_or(|(s, _)| s != source) {
            let (sampler, depth) = (&self.sampler, &target.depth);
            let groups = taa_groups(device, res, sampler, source, &taa.history, depth);
            taa.source = Some((source.clone(), groups));
        }
    }

    /// The size TAA's resolve this frame is at, if `jitter` had it on and it has a history.
    pub(super) fn taa_output(&self) -> Option<[u32; 2]> {
        self.taa_frame().map(|(_, frame, _)| frame.output_size)
    }

    /// TAA's resolve of this frame from its source (`set_taa_source`), unsharpened, copied onto
    /// `onto`, a texture of `taa_output`'s size in the history's format. False, with nothing
    /// done, where TAA doesn't resolve this frame or the sizes differ.
    pub(super) fn resolve_taa_onto(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        onto: &wgpu::Texture,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> bool {
        let gpu = (device, queue);
        let listener = crate::render_slots::upscale::listener();
        self.resolve_taa_onto_with(gpu, uploads, encoder, onto, timing, listener)
    }

    fn resolve_taa_onto_with(
        &self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        onto: &wgpu::Texture,
        timing: Option<&mut super::pack_timing::PassTiming>,
        listener: Option<crate::render_slots::upscale::Draw>,
    ) -> bool {
        let (Some(target), Some((res, frame, taa))) = (&self.target, self.taa_frame()) else {
            return false;
        };
        if taa.size != [onto.width(), onto.height()] || onto.format() != HISTORY_FORMAT {
            return false;
        }
        let index = frame.index;
        let (_, handled, _) = self.resolve_upscaler_with(
            device, queue, uploads, encoder, target, res, frame, taa, timing, listener,
        );
        // A hooked upscaler wrote its own texture, TAA its history.
        let written = match &taa.external {
            Some(external) if handled => &external.texture,
            _ => taa.history[(index % 2) as usize].texture(),
        };
        encoder.copy_texture_to_texture(written.as_image_copy(), onto.as_image_copy(), onto.size());
        true
    }

    #[cfg(test)]
    pub(super) fn resolve_taa(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> Option<wgpu::TextureView> {
        let mut uploads = super::upload::Uploads::new(device);
        let view = self.resolve_taa_staged(device, queue, &mut uploads, encoder, timing);
        uploads.finish(encoder);
        view
    }

    /// What TAA resolves this frame, when `jitter` had it on and the target has a history.
    fn taa_frame(&self) -> Option<(&TaaResources, UpscaleFrame<'_>, &History)> {
        let target = self.target.as_ref()?;
        let taa = target
            .taa
            .as_ref()
            .filter(|_| self.taa_previous.is_some())?;
        let res = self.taa_resources.as_ref()?;
        let frame = UpscaleFrame {
            // A pack's last picture where it has one (`set_taa_source`), as TAA reads.
            color: taa.source.as_ref().map_or(&target.color, |(view, _)| view),
            depth: &target.depth,
            render_size: target.size,
            output_size: taa.size,
            jitter_clip: [self.taa_this_frame.jitter[0], self.taa_this_frame.jitter[1]],
            jitter_pixels: self.jitter_pixels(),
            reproject: self.taa_this_frame.reproject,
            motion: self.taa_this_frame.motion,
            reset: self.taa_this_frame.jitter[2] > 0.5,
            index: self.taa_frame,
            motion_field: self.motion.as_ref(),
            linear: taa.source.is_some(),
        };
        Some((res, frame, taa))
    }

    /// Whether the camera has cut this frame (`camera_cut`), from `jitter` on.
    pub(super) fn has_camera_cut(&self) -> bool {
        self.camera_cut
    }

    /// Whether this frame's upscaler reads per-pixel motion (a hooked `native_upscale`): the game
    /// then poses entities on the CPU and draws the motion guide and field.
    pub(super) fn upscaler_wants_motion(&self) -> bool {
        self.taa_on && crate::render_slots::upscale::is_installed()
    }

    /// A frame was given up: its motion target may be one that failed to be made, and what it
    /// wrote to the history (TAA's or a hooked upscaler's) never ran, so the next one starts again.
    /// Its command buffers must not run with the next frame's either.
    pub(super) fn drop_motion(&mut self) {
        drop(self.take_head());
        self.forget_history();
        self.motion = None;
        self.motion_field = None;
    }

    /// What a mod runs ahead of the rest of the frame (`take_head`).
    pub(super) fn head(&mut self) -> &mut Vec<wgpu::CommandBuffer> {
        self.head
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// This frame's per-pixel motion, where `resolve_motion` wrote it.
    pub(super) fn motion(&self) -> Option<&wgpu::TextureView> {
        self.motion.as_ref()
    }

    /// Writes this frame's per-pixel motion from the motion `guide`, for `UpscaleFrame::motion_field`
    /// and a mod's frame generator. `reproject`: this frame's unjittered clip space to the last
    /// one's, where TAA is off and keeps none.
    pub(super) fn resolve_motion(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        guide: &wgpu::TextureView,
        reproject: Option<Mat4>,
    ) {
        let jitter = self.jitter_clip();
        let Some(target) = &self.target else { return };
        let reproject = if self.taa_on {
            self.taa_this_frame.reproject
        } else {
            reproject.unwrap_or_default().to_cols_array_2d()
        };
        let field = self
            .motion_field
            .get_or_insert_with(|| super::motion_field::MotionField::new(device));
        self.motion = Some(field.draw(
            device,
            queue,
            encoder,
            super::motion_field::Inputs {
                guide,
                depth: &target.depth,
                size: target.size,
                reproject,
                jitter,
            },
        ));
    }

    /// Draw what `group` binds (`bind`) onto `screen`.
    pub fn finish_with(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        group: &wgpu::BindGroup,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let pipeline = if self.antialias {
            &self.fxaa
        } else {
            &self.copy
        };
        self.draw_onto(encoder, screen, group, pipeline, timing);
    }

    /// Draw what `group` binds onto `screen` through `pipeline`.
    fn draw_onto(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        group: &wgpu::BindGroup,
        pipeline: &wgpu::RenderPipeline,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let attachments = [Some(wgpu::RenderPassColorAttachment {
            view: screen,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Horizon post"),
            timestamp_writes: timing.and_then(|t| t.writes("Post")),
            color_attachments: &attachments,
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// `fs_taa` for the 2.2-encoded world, or for a pack's linear light (its override).
fn taa_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    linear: bool,
) -> wgpu::RenderPipeline {
    let constants = [("linear_light", f64::from(u8::from(linear)))];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Horizon TAA"),
        layout: Some(layout),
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
            entry_point: Some("fs_taa"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            },
            targets: &[Some(wgpu::ColorTargetState {
                format: HISTORY_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// `fs_sharpen` at `sharpness` (its override), drawing onto `format`.
fn sharpen_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    sharpness: f32,
) -> wgpu::RenderPipeline {
    let constants = [("sharpness", f64::from(sharpness))];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Horizon sharpen"),
        layout: Some(layout),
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
            entry_point: Some("fs_sharpen"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            },
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// This frame's clip space to the previous frame's, for camera-relative projections:
/// a point `camera - previous_camera` further from the previous camera than from this one.
pub(super) fn reprojection(
    previous: DMat4,
    previous_camera: DVec3,
    current: DMat4,
    camera: DVec3,
) -> DMat4 {
    previous * DMat4::from_translation(camera - previous_camera) * current.inverse()
}

/// The radical inverse of `i` in `base`: a low-discrepancy sequence in 0..1.
/// The world's size and the output's for `window` at resolution scale `scale`, the world
/// drawn smaller by TAA's `upscale` (1 without it).
fn sizes(window: [u32; 2], scale: f32, upscale: f32) -> ([u32; 2], [u32; 2]) {
    let output = window.map(|v| ((v as f32 * scale).round() as u32).clamp(1, 8192));
    (
        output.map(|v| ((v as f32 / upscale).round() as u32).max(1)),
        output,
    )
}

fn halton(mut i: u32, base: u32) -> f32 {
    let (mut f, mut r) = (1.0, 0.0);
    while i > 0 {
        f /= base as f32;
        r += f * (i % base) as f32;
        i /= base;
    }
    r
}

/// Farther than this between two frames, the camera has cut (a teleport, a respawn, a portal):
/// what history holds shows another place, so TAA and the motion guide start again. Flying with
/// rockets moves under 2 blocks a frame even at 20 fps.
pub(super) const CAMERA_CUT: f64 = 8.0;

/// Whether a camera that moved by `last` the frame before and by `step` this one has cut. A
/// steady ride (a boat on blue ice at 8 fps) moves about as far each frame and keeps its history.
fn camera_cut(last: DVec3, step: DVec3) -> bool {
    step.length() > CAMERA_CUT && step.distance(last) > step.length() / 2.0
}

#[cfg(test)]
mod tests;
